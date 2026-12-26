//! Deterministic procedural SFX & foley synthesizer and event queue.
//!
//! Synthesizes zero-asset foley and sound effects on the fly using pure `libm`
//! math (filtered burst noise, damped modal resonator banks, pitch-swept
//! oscillators, ADSR envelopes, and soft-clipping limiter) so native desktop,
//! mobile, and WebAssembly hosts produce bit-identical PCM waveforms.

use crate::{AudioDsp, AudioListenerFrame, AudioRoomFrame, AudioSpatial};
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};

pub const FOLEY_QUEUE: &str = "engine.foley_queue@1";
pub const MAX_FOLEY_EVENTS: usize = 64;
pub const MAX_MODAL_PARTIALS: usize = 6;
pub const MAX_PROCEDURAL_DURATION_SEC: f32 = 4.0;
pub const MIN_PROCEDURAL_DURATION_SEC: f32 = 0.005;
pub const MIN_PROCEDURAL_SAMPLE_RATE: u32 = 8_000;
pub const MAX_PROCEDURAL_SAMPLE_RATE: u32 = 192_000;
const MAX_FOLEY_DURATION_TICKS: u32 = 216_000;
const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;
const DENORMAL_FLOOR: f32 = 1e-20;

#[inline]
fn normalize_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

#[inline]
fn flush_denormal(v: f32) -> f32 {
    if v.is_finite() && v.abs() >= DENORMAL_FLOOR {
        v
    } else {
        0.0
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn f32_wire_safe(v: f32) -> bool {
    v.is_finite() && v != -0.0
}

fn default_one() -> f32 {
    1.0
}
fn default_noise_hz() -> f32 {
    1200.0
}
fn default_noise_q() -> f32 {
    1.0
}
fn default_duration() -> f32 {
    0.2
}
fn default_sweep_curve() -> f32 {
    1.0
}
fn default_duration_ticks() -> u32 {
    12
}

/// Built-in procedural foley & SFX presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoleyPreset {
    FootstepStone,
    FootstepWood,
    FootstepGrass,
    FootstepMetal,
    ImpactSoft,
    ImpactHeavy,
    MetallicClang,
    Explosion,
    Whoosh,
    Laser,
    UiClick,
    UiConfirm,
    Chime,
}

impl FoleyPreset {
    /// All 13 built-in foley presets in canonical order.
    pub const ALL: [FoleyPreset; 13] = [
        Self::FootstepStone,
        Self::FootstepWood,
        Self::FootstepGrass,
        Self::FootstepMetal,
        Self::ImpactSoft,
        Self::ImpactHeavy,
        Self::MetallicClang,
        Self::Explosion,
        Self::Whoosh,
        Self::Laser,
        Self::UiClick,
        Self::UiConfirm,
        Self::Chime,
    ];

    #[inline]
    pub const fn tag_id(self) -> u64 {
        match self {
            Self::FootstepStone => 1,
            Self::FootstepWood => 2,
            Self::FootstepGrass => 3,
            Self::FootstepMetal => 4,
            Self::ImpactSoft => 5,
            Self::ImpactHeavy => 6,
            Self::MetallicClang => 7,
            Self::Explosion => 8,
            Self::Whoosh => 9,
            Self::Laser => 10,
            Self::UiClick => 11,
            Self::UiConfirm => 12,
            Self::Chime => 13,
        }
    }

    /// Resolve this preset into its deterministic parametric synthesis recipe.
    pub fn to_recipe(self) -> ProceduralSfxRecipe {
        match self {
            Self::FootstepStone => ProceduralSfxRecipe {
                duration_sec: 0.14,
                noise_mix: 0.65,
                noise_filter_hz: 1850.0,
                noise_q: 1.4,
                noise_bandpass: true,
                noise_decay_sec: 0.028,
                osc_mix: 0.45,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 155.0,
                osc_end_hz: 52.0,
                osc_sweep_curve: 0.65,
                envelope: AdsrEnvelope {
                    attack_sec: 0.002,
                    decay_sec: 0.045,
                    sustain_level: 0.0,
                    release_sec: 0.02,
                },
                modal_mix: 0.55,
                modals: vec![
                    ModalPartial {
                        freq_hz: 320.0,
                        decay_sec: 0.035,
                        amplitude: 0.7,
                    },
                    ModalPartial {
                        freq_hz: 760.0,
                        decay_sec: 0.028,
                        amplitude: 0.5,
                    },
                    ModalPartial {
                        freq_hz: 1520.0,
                        decay_sec: 0.02,
                        amplitude: 0.35,
                    },
                ],
                drive: 1.35,
                stereo_width: 0.15,
            },
            Self::FootstepWood => ProceduralSfxRecipe {
                duration_sec: 0.16,
                noise_mix: 0.45,
                noise_filter_hz: 820.0,
                noise_q: 1.6,
                noise_bandpass: true,
                noise_decay_sec: 0.025,
                osc_mix: 0.5,
                osc_waveform: OscWaveform::Triangle,
                osc_start_hz: 135.0,
                osc_end_hz: 64.0,
                osc_sweep_curve: 0.75,
                envelope: AdsrEnvelope {
                    attack_sec: 0.002,
                    decay_sec: 0.055,
                    sustain_level: 0.0,
                    release_sec: 0.02,
                },
                modal_mix: 0.75,
                modals: vec![
                    ModalPartial {
                        freq_hz: 185.0,
                        decay_sec: 0.065,
                        amplitude: 0.85,
                    },
                    ModalPartial {
                        freq_hz: 410.0,
                        decay_sec: 0.055,
                        amplitude: 0.65,
                    },
                    ModalPartial {
                        freq_hz: 690.0,
                        decay_sec: 0.042,
                        amplitude: 0.42,
                    },
                    ModalPartial {
                        freq_hz: 1120.0,
                        decay_sec: 0.03,
                        amplitude: 0.25,
                    },
                ],
                drive: 1.2,
                stereo_width: 0.18,
            },
            Self::FootstepGrass => ProceduralSfxRecipe {
                duration_sec: 0.19,
                noise_mix: 0.9,
                noise_filter_hz: 2400.0,
                noise_q: 0.85,
                noise_bandpass: true,
                noise_decay_sec: 0.085,
                osc_mix: 0.25,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 95.0,
                osc_end_hz: 44.0,
                osc_sweep_curve: 0.9,
                envelope: AdsrEnvelope {
                    attack_sec: 0.015,
                    decay_sec: 0.09,
                    sustain_level: 0.05,
                    release_sec: 0.05,
                },
                modal_mix: 0.12,
                modals: vec![ModalPartial {
                    freq_hz: 260.0,
                    decay_sec: 0.03,
                    amplitude: 0.35,
                }],
                drive: 1.05,
                stereo_width: 0.35,
            },
            Self::FootstepMetal => ProceduralSfxRecipe {
                duration_sec: 0.24,
                noise_mix: 0.5,
                noise_filter_hz: 3200.0,
                noise_q: 1.5,
                noise_bandpass: true,
                noise_decay_sec: 0.022,
                osc_mix: 0.3,
                osc_waveform: OscWaveform::Triangle,
                osc_start_hz: 220.0,
                osc_end_hz: 95.0,
                osc_sweep_curve: 0.6,
                envelope: AdsrEnvelope {
                    attack_sec: 0.001,
                    decay_sec: 0.04,
                    sustain_level: 0.0,
                    release_sec: 0.02,
                },
                modal_mix: 0.85,
                modals: vec![
                    ModalPartial {
                        freq_hz: 420.0,
                        decay_sec: 0.14,
                        amplitude: 0.65,
                    },
                    ModalPartial {
                        freq_hz: 980.0,
                        decay_sec: 0.16,
                        amplitude: 0.6,
                    },
                    ModalPartial {
                        freq_hz: 1690.0,
                        decay_sec: 0.13,
                        amplitude: 0.5,
                    },
                    ModalPartial {
                        freq_hz: 2540.0,
                        decay_sec: 0.1,
                        amplitude: 0.38,
                    },
                    ModalPartial {
                        freq_hz: 3810.0,
                        decay_sec: 0.075,
                        amplitude: 0.26,
                    },
                ],
                drive: 1.3,
                stereo_width: 0.22,
            },
            Self::ImpactSoft => ProceduralSfxRecipe {
                duration_sec: 0.18,
                noise_mix: 0.55,
                noise_filter_hz: 520.0,
                noise_q: 0.9,
                noise_bandpass: false,
                noise_decay_sec: 0.055,
                osc_mix: 0.75,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 165.0,
                osc_end_hz: 42.0,
                osc_sweep_curve: 0.6,
                envelope: AdsrEnvelope {
                    attack_sec: 0.002,
                    decay_sec: 0.11,
                    sustain_level: 0.0,
                    release_sec: 0.03,
                },
                modal_mix: 0.35,
                modals: vec![
                    ModalPartial {
                        freq_hz: 145.0,
                        decay_sec: 0.065,
                        amplitude: 0.65,
                    },
                    ModalPartial {
                        freq_hz: 295.0,
                        decay_sec: 0.045,
                        amplitude: 0.4,
                    },
                ],
                drive: 1.4,
                stereo_width: 0.15,
            },
            Self::ImpactHeavy => ProceduralSfxRecipe {
                duration_sec: 0.42,
                noise_mix: 0.75,
                noise_filter_hz: 680.0,
                noise_q: 1.0,
                noise_bandpass: false,
                noise_decay_sec: 0.15,
                osc_mix: 0.9,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 185.0,
                osc_end_hz: 28.0,
                osc_sweep_curve: 0.45,
                envelope: AdsrEnvelope {
                    attack_sec: 0.001,
                    decay_sec: 0.28,
                    sustain_level: 0.0,
                    release_sec: 0.08,
                },
                modal_mix: 0.55,
                modals: vec![
                    ModalPartial {
                        freq_hz: 85.0,
                        decay_sec: 0.19,
                        amplitude: 0.9,
                    },
                    ModalPartial {
                        freq_hz: 195.0,
                        decay_sec: 0.14,
                        amplitude: 0.65,
                    },
                    ModalPartial {
                        freq_hz: 430.0,
                        decay_sec: 0.095,
                        amplitude: 0.45,
                    },
                ],
                drive: 2.2,
                stereo_width: 0.25,
            },
            Self::MetallicClang => ProceduralSfxRecipe {
                duration_sec: 0.65,
                noise_mix: 0.4,
                noise_filter_hz: 4200.0,
                noise_q: 1.8,
                noise_bandpass: true,
                noise_decay_sec: 0.018,
                osc_mix: 0.2,
                osc_waveform: OscWaveform::Triangle,
                osc_start_hz: 480.0,
                osc_end_hz: 240.0,
                osc_sweep_curve: 0.5,
                envelope: AdsrEnvelope {
                    attack_sec: 0.001,
                    decay_sec: 0.04,
                    sustain_level: 0.0,
                    release_sec: 0.015,
                },
                modal_mix: 1.0,
                modals: vec![
                    ModalPartial {
                        freq_hz: 523.0,
                        decay_sec: 0.48,
                        amplitude: 0.72,
                    },
                    ModalPartial {
                        freq_hz: 1190.0,
                        decay_sec: 0.42,
                        amplitude: 0.66,
                    },
                    ModalPartial {
                        freq_hz: 2070.0,
                        decay_sec: 0.34,
                        amplitude: 0.54,
                    },
                    ModalPartial {
                        freq_hz: 2890.0,
                        decay_sec: 0.28,
                        amplitude: 0.42,
                    },
                    ModalPartial {
                        freq_hz: 4120.0,
                        decay_sec: 0.22,
                        amplitude: 0.32,
                    },
                    ModalPartial {
                        freq_hz: 5640.0,
                        decay_sec: 0.16,
                        amplitude: 0.22,
                    },
                ],
                drive: 1.5,
                stereo_width: 0.35,
            },
            Self::Explosion => ProceduralSfxRecipe {
                duration_sec: 1.1,
                noise_mix: 1.0,
                noise_filter_hz: 420.0,
                noise_q: 0.75,
                noise_bandpass: false,
                noise_decay_sec: 0.62,
                osc_mix: 0.85,
                osc_waveform: OscWaveform::Sawtooth,
                osc_start_hz: 125.0,
                osc_end_hz: 22.0,
                osc_sweep_curve: 0.4,
                envelope: AdsrEnvelope {
                    attack_sec: 0.003,
                    decay_sec: 0.55,
                    sustain_level: 0.1,
                    release_sec: 0.35,
                },
                modal_mix: 0.4,
                modals: vec![
                    ModalPartial {
                        freq_hz: 62.0,
                        decay_sec: 0.45,
                        amplitude: 0.85,
                    },
                    ModalPartial {
                        freq_hz: 135.0,
                        decay_sec: 0.32,
                        amplitude: 0.6,
                    },
                    ModalPartial {
                        freq_hz: 280.0,
                        decay_sec: 0.2,
                        amplitude: 0.4,
                    },
                    ModalPartial {
                        freq_hz: 540.0,
                        decay_sec: 0.12,
                        amplitude: 0.28,
                    },
                ],
                drive: 2.8,
                stereo_width: 0.45,
            },
            Self::Whoosh => ProceduralSfxRecipe {
                duration_sec: 0.38,
                noise_mix: 0.95,
                noise_filter_hz: 920.0,
                noise_q: 1.9,
                noise_bandpass: true,
                noise_decay_sec: 0.2,
                osc_mix: 0.3,
                osc_waveform: OscWaveform::Triangle,
                osc_start_hz: 270.0,
                osc_end_hz: 105.0,
                osc_sweep_curve: 1.1,
                envelope: AdsrEnvelope {
                    attack_sec: 0.085,
                    decay_sec: 0.14,
                    sustain_level: 0.15,
                    release_sec: 0.12,
                },
                modal_mix: 0.0,
                modals: Vec::new(),
                drive: 1.15,
                stereo_width: 0.5,
            },
            Self::Laser => ProceduralSfxRecipe {
                duration_sec: 0.22,
                noise_mix: 0.25,
                noise_filter_hz: 4400.0,
                noise_q: 1.5,
                noise_bandpass: true,
                noise_decay_sec: 0.02,
                osc_mix: 0.95,
                osc_waveform: OscWaveform::Sawtooth,
                osc_start_hz: 1850.0,
                osc_end_hz: 175.0,
                osc_sweep_curve: 0.35,
                envelope: AdsrEnvelope {
                    attack_sec: 0.002,
                    decay_sec: 0.16,
                    sustain_level: 0.0,
                    release_sec: 0.04,
                },
                modal_mix: 0.25,
                modals: vec![ModalPartial {
                    freq_hz: 1320.0,
                    decay_sec: 0.045,
                    amplitude: 0.45,
                }],
                drive: 1.65,
                stereo_width: 0.2,
            },
            Self::UiClick => ProceduralSfxRecipe {
                duration_sec: 0.045,
                noise_mix: 0.55,
                noise_filter_hz: 3600.0,
                noise_q: 2.0,
                noise_bandpass: true,
                noise_decay_sec: 0.008,
                osc_mix: 0.7,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 1650.0,
                osc_end_hz: 880.0,
                osc_sweep_curve: 0.6,
                envelope: AdsrEnvelope {
                    attack_sec: 0.001,
                    decay_sec: 0.018,
                    sustain_level: 0.0,
                    release_sec: 0.008,
                },
                modal_mix: 0.5,
                modals: vec![ModalPartial {
                    freq_hz: 2450.0,
                    decay_sec: 0.012,
                    amplitude: 0.6,
                }],
                drive: 1.1,
                stereo_width: 0.0,
            },
            Self::UiConfirm => ProceduralSfxRecipe {
                duration_sec: 0.28,
                noise_mix: 0.08,
                noise_filter_hz: 3200.0,
                noise_q: 1.5,
                noise_bandpass: true,
                noise_decay_sec: 0.01,
                osc_mix: 0.65,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 587.33,
                osc_end_hz: 880.0,
                osc_sweep_curve: 0.35,
                envelope: AdsrEnvelope {
                    attack_sec: 0.004,
                    decay_sec: 0.18,
                    sustain_level: 0.08,
                    release_sec: 0.07,
                },
                modal_mix: 0.75,
                modals: vec![
                    ModalPartial {
                        freq_hz: 880.0,
                        decay_sec: 0.19,
                        amplitude: 0.7,
                    },
                    ModalPartial {
                        freq_hz: 1318.51,
                        decay_sec: 0.16,
                        amplitude: 0.5,
                    },
                    ModalPartial {
                        freq_hz: 1760.0,
                        decay_sec: 0.12,
                        amplitude: 0.32,
                    },
                ],
                drive: 1.0,
                stereo_width: 0.12,
            },
            Self::Chime => ProceduralSfxRecipe {
                duration_sec: 0.85,
                noise_mix: 0.06,
                noise_filter_hz: 5200.0,
                noise_q: 2.2,
                noise_bandpass: true,
                noise_decay_sec: 0.01,
                osc_mix: 0.35,
                osc_waveform: OscWaveform::Sine,
                osc_start_hz: 523.25,
                osc_end_hz: 523.25,
                osc_sweep_curve: 1.0,
                envelope: AdsrEnvelope {
                    attack_sec: 0.003,
                    decay_sec: 0.65,
                    sustain_level: 0.0,
                    release_sec: 0.15,
                },
                modal_mix: 0.95,
                modals: vec![
                    ModalPartial {
                        freq_hz: 523.25,
                        decay_sec: 0.72,
                        amplitude: 0.8,
                    },
                    ModalPartial {
                        freq_hz: 1046.5,
                        decay_sec: 0.58,
                        amplitude: 0.55,
                    },
                    ModalPartial {
                        freq_hz: 1567.98,
                        decay_sec: 0.45,
                        amplitude: 0.42,
                    },
                    ModalPartial {
                        freq_hz: 2093.0,
                        decay_sec: 0.36,
                        amplitude: 0.3,
                    },
                    ModalPartial {
                        freq_hz: 2637.02,
                        decay_sec: 0.28,
                        amplitude: 0.22,
                    },
                    ModalPartial {
                        freq_hz: 3135.96,
                        decay_sec: 0.21,
                        amplitude: 0.15,
                    },
                ],
                drive: 1.0,
                stereo_width: 0.3,
            },
        }
    }
}

/// Oscillator waveform shape for procedural synthesis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OscWaveform {
    #[default]
    Sine,
    Triangle,
    Sawtooth,
    Square,
}

/// Linear ADSR amplitude envelope in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdsrEnvelope {
    pub attack_sec: f32,
    pub decay_sec: f32,
    pub sustain_level: f32,
    pub release_sec: f32,
}

impl Default for AdsrEnvelope {
    fn default() -> Self {
        Self {
            attack_sec: 0.003,
            decay_sec: 0.08,
            sustain_level: 0.1,
            release_sec: 0.05,
        }
    }
}

/// A single damped resonant partial in a modal resonator bank (metal, wood, stone, chimes).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModalPartial {
    pub freq_hz: f32,
    pub decay_sec: f32,
    pub amplitude: f32,
}

impl Default for ModalPartial {
    fn default() -> Self {
        Self {
            freq_hz: 440.0,
            decay_sec: 0.1,
            amplitude: 0.5,
        }
    }
}

/// Parametric procedural SFX recipe combining filtered burst noise, a modal
/// resonator bank, a pitch-swept oscillator with ADSR envelope, and soft-clip drive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProceduralSfxRecipe {
    #[serde(default = "default_duration")]
    pub duration_sec: f32,
    pub noise_mix: f32,
    #[serde(default = "default_noise_hz")]
    pub noise_filter_hz: f32,
    #[serde(default = "default_noise_q")]
    pub noise_q: f32,
    pub noise_bandpass: bool,
    pub noise_decay_sec: f32,
    pub osc_mix: f32,
    pub osc_waveform: OscWaveform,
    pub osc_start_hz: f32,
    pub osc_end_hz: f32,
    #[serde(default = "default_sweep_curve")]
    pub osc_sweep_curve: f32,
    pub envelope: AdsrEnvelope,
    pub modal_mix: f32,
    pub modals: Vec<ModalPartial>,
    #[serde(default = "default_one")]
    pub drive: f32,
    pub stereo_width: f32,
}

impl Default for ProceduralSfxRecipe {
    fn default() -> Self {
        FoleyPreset::ImpactSoft.to_recipe()
    }
}

/// Either a built-in [`FoleyPreset`] or a custom [`ProceduralSfxRecipe`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProceduralSfx {
    Preset { preset: FoleyPreset },
    Custom { recipe: ProceduralSfxRecipe },
}

impl Default for ProceduralSfx {
    fn default() -> Self {
        Self::Preset {
            preset: FoleyPreset::UiClick,
        }
    }
}

impl From<FoleyPreset> for ProceduralSfx {
    fn from(preset: FoleyPreset) -> Self {
        Self::Preset { preset }
    }
}

impl From<ProceduralSfxRecipe> for ProceduralSfx {
    fn from(recipe: ProceduralSfxRecipe) -> Self {
        Self::Custom { recipe }
    }
}

impl ProceduralSfx {
    pub fn to_recipe(&self) -> ProceduralSfxRecipe {
        match self {
            Self::Preset { preset } => preset.to_recipe(),
            Self::Custom { recipe } => recipe.clone(),
        }
    }

    pub fn tag_id(&self) -> u64 {
        match self {
            Self::Preset { preset } => preset.tag_id(),
            Self::Custom { .. } => 0xC057_0001,
        }
    }

    pub fn duration_sec(&self) -> f32 {
        match self {
            Self::Preset { preset } => preset.to_recipe().duration_sec,
            Self::Custom { recipe } => recipe.duration_sec,
        }
    }
}

/// Validate a [`ProceduralSfxRecipe`].
pub fn validate_procedural_sfx_recipe(recipe: &ProceduralSfxRecipe) -> Result<(), String> {
    if !recipe.duration_sec.is_finite()
        || !(MIN_PROCEDURAL_DURATION_SEC..=MAX_PROCEDURAL_DURATION_SEC)
            .contains(&recipe.duration_sec)
    {
        return Err(format!(
            "ProceduralSfxRecipe duration_sec must be finite in {MIN_PROCEDURAL_DURATION_SEC}..={MAX_PROCEDURAL_DURATION_SEC}"
        ));
    }
    if !recipe.noise_mix.is_finite() || !(0.0..=1.0).contains(&recipe.noise_mix) {
        return Err("ProceduralSfxRecipe noise_mix must be finite in 0..=1".into());
    }
    if !recipe.noise_filter_hz.is_finite() || !(20.0..=20_000.0).contains(&recipe.noise_filter_hz) {
        return Err("ProceduralSfxRecipe noise_filter_hz must be finite in 20..=20000".into());
    }
    if !recipe.noise_q.is_finite() || !(0.25..=16.0).contains(&recipe.noise_q) {
        return Err("ProceduralSfxRecipe noise_q must be finite in 0.25..=16".into());
    }
    if !recipe.noise_decay_sec.is_finite()
        || !(0.001..=MAX_PROCEDURAL_DURATION_SEC).contains(&recipe.noise_decay_sec)
    {
        return Err("ProceduralSfxRecipe noise_decay_sec must be finite in 0.001..=4".into());
    }
    if !recipe.osc_mix.is_finite() || !(0.0..=1.0).contains(&recipe.osc_mix) {
        return Err("ProceduralSfxRecipe osc_mix must be finite in 0..=1".into());
    }
    if !recipe.osc_start_hz.is_finite()
        || !(10.0..=20_000.0).contains(&recipe.osc_start_hz)
        || !recipe.osc_end_hz.is_finite()
        || !(10.0..=20_000.0).contains(&recipe.osc_end_hz)
    {
        return Err("ProceduralSfxRecipe osc frequencies must be finite in 10..=20000".into());
    }
    if !recipe.osc_sweep_curve.is_finite() || !(0.1..=8.0).contains(&recipe.osc_sweep_curve) {
        return Err("ProceduralSfxRecipe osc_sweep_curve must be finite in 0.1..=8".into());
    }
    let env = recipe.envelope;
    if !env.attack_sec.is_finite()
        || !(0.0..=MAX_PROCEDURAL_DURATION_SEC).contains(&env.attack_sec)
        || !env.decay_sec.is_finite()
        || !(0.0..=MAX_PROCEDURAL_DURATION_SEC).contains(&env.decay_sec)
        || !env.sustain_level.is_finite()
        || !(0.0..=1.0).contains(&env.sustain_level)
        || !env.release_sec.is_finite()
        || !(0.0..=MAX_PROCEDURAL_DURATION_SEC).contains(&env.release_sec)
    {
        return Err("ProceduralSfxRecipe envelope has invalid parameters".into());
    }
    if !recipe.modal_mix.is_finite() || !(0.0..=1.0).contains(&recipe.modal_mix) {
        return Err("ProceduralSfxRecipe modal_mix must be finite in 0..=1".into());
    }
    if recipe.modals.len() > MAX_MODAL_PARTIALS {
        return Err(format!(
            "ProceduralSfxRecipe supports at most {MAX_MODAL_PARTIALS} modal partials"
        ));
    }
    for modal in &recipe.modals {
        if !modal.freq_hz.is_finite()
            || !(20.0..=20_000.0).contains(&modal.freq_hz)
            || !modal.decay_sec.is_finite()
            || !(0.002..=MAX_PROCEDURAL_DURATION_SEC).contains(&modal.decay_sec)
            || !modal.amplitude.is_finite()
            || !(0.0..=2.0).contains(&modal.amplitude)
        {
            return Err("ProceduralSfxRecipe modal partial out of range".into());
        }
    }
    if !recipe.drive.is_finite() || !(0.25..=8.0).contains(&recipe.drive) {
        return Err("ProceduralSfxRecipe drive must be finite in 0.25..=8".into());
    }
    if !recipe.stereo_width.is_finite() || !(0.0..=1.0).contains(&recipe.stereo_width) {
        return Err("ProceduralSfxRecipe stereo_width must be finite in 0..=1".into());
    }
    Ok(())
}

fn recipe_wire_eligible(recipe: &ProceduralSfxRecipe) -> bool {
    f32_wire_safe(recipe.duration_sec)
        && f32_wire_safe(recipe.noise_mix)
        && f32_wire_safe(recipe.noise_filter_hz)
        && f32_wire_safe(recipe.noise_q)
        && f32_wire_safe(recipe.noise_decay_sec)
        && f32_wire_safe(recipe.osc_mix)
        && f32_wire_safe(recipe.osc_start_hz)
        && f32_wire_safe(recipe.osc_end_hz)
        && f32_wire_safe(recipe.osc_sweep_curve)
        && f32_wire_safe(recipe.envelope.attack_sec)
        && f32_wire_safe(recipe.envelope.decay_sec)
        && f32_wire_safe(recipe.envelope.sustain_level)
        && f32_wire_safe(recipe.envelope.release_sec)
        && f32_wire_safe(recipe.modal_mix)
        && f32_wire_safe(recipe.drive)
        && f32_wire_safe(recipe.stereo_width)
        && recipe.modals.iter().all(|m| {
            f32_wire_safe(m.freq_hz) && f32_wire_safe(m.decay_sec) && f32_wire_safe(m.amplitude)
        })
}

/// A deterministic procedural foley event stored in [`FoleyQueue`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FoleyEvent {
    pub id: u64,
    pub sfx: ProceduralSfx,
    pub seed: u64,
    #[serde(default = "default_one")]
    pub pitch: f32,
    pub pitch_variation: f32,
    #[serde(default = "default_one")]
    pub intensity: f32,
    #[serde(default = "default_one")]
    pub gain: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial: Option<AudioSpatial>,
    #[serde(default)]
    pub dsp: AudioDsp,
    pub age_ticks: u32,
    #[serde(default = "default_duration_ticks")]
    pub duration_ticks: u32,
}

impl Default for FoleyEvent {
    fn default() -> Self {
        Self {
            id: 0,
            sfx: ProceduralSfx::default(),
            seed: 1,
            pitch: 1.0,
            pitch_variation: 0.0,
            intensity: 1.0,
            gain: 1.0,
            position: None,
            spatial: None,
            dsp: AudioDsp::default(),
            age_ticks: 0,
            duration_ticks: default_duration_ticks(),
        }
    }
}

impl FoleyEvent {
    /// Create a new foley event for a built-in preset at a nominal 60 Hz tick budget.
    pub fn preset(
        preset: FoleyPreset,
        seed: u64,
        intensity: f32,
        position: Option<[f32; 3]>,
    ) -> Self {
        let recipe = preset.to_recipe();
        let duration_ticks = ((recipe.duration_sec * 60.0) + 1.0) as u32;
        Self {
            id: 0,
            sfx: ProceduralSfx::Preset { preset },
            seed: seed.min(SAFE_WIRE_U64),
            pitch: 1.0,
            pitch_variation: 0.0,
            intensity: normalize_zero(intensity.clamp(0.0, 1.0)),
            gain: 1.0,
            position,
            spatial: None,
            dsp: AudioDsp::default(),
            age_ticks: 0,
            duration_ticks: duration_ticks.clamp(1, MAX_FOLEY_DURATION_TICKS),
        }
    }

    /// Create a new foley event for a custom procedural recipe.
    pub fn custom(
        recipe: ProceduralSfxRecipe,
        seed: u64,
        intensity: f32,
        position: Option<[f32; 3]>,
    ) -> Self {
        let duration_ticks = ((recipe.duration_sec * 60.0) + 1.0) as u32;
        Self {
            id: 0,
            sfx: ProceduralSfx::Custom { recipe },
            seed: seed.min(SAFE_WIRE_U64),
            pitch: 1.0,
            pitch_variation: 0.0,
            intensity: normalize_zero(intensity.clamp(0.0, 1.0)),
            gain: 1.0,
            position,
            spatial: None,
            dsp: AudioDsp::default(),
            age_ticks: 0,
            duration_ticks: duration_ticks.clamp(1, MAX_FOLEY_DURATION_TICKS),
        }
    }
}

pub fn validate_foley_event(event: &FoleyEvent) -> Result<(), String> {
    if event.id > SAFE_WIRE_U64 || event.seed > SAFE_WIRE_U64 {
        return Err("FoleyEvent id/seed exceeds safe wire integer range".into());
    }
    if let ProceduralSfx::Custom { recipe } = &event.sfx {
        validate_procedural_sfx_recipe(recipe)?;
    }
    if !event.pitch.is_finite() || !(0.25..=4.0).contains(&event.pitch) {
        return Err("FoleyEvent pitch must be finite in 0.25..=4.0".into());
    }
    if !event.pitch_variation.is_finite() || !(0.0..=0.5).contains(&event.pitch_variation) {
        return Err("FoleyEvent pitch_variation must be finite in 0..=0.5".into());
    }
    if !event.intensity.is_finite() || !(0.0..=1.0).contains(&event.intensity) {
        return Err("FoleyEvent intensity must be finite in 0..=1".into());
    }
    if !event.gain.is_finite() || !(0.0..=4.0).contains(&event.gain) {
        return Err("FoleyEvent gain must be finite in 0..=4".into());
    }
    if let Some(pos) = event.position
        && pos.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.0)
    {
        return Err("FoleyEvent position must be finite within +-1e6".into());
    }
    if let Some(spatial) = &event.spatial
        && (!spatial.min_distance.is_finite()
            || !spatial.max_distance.is_finite()
            || spatial.min_distance <= 0.0
            || spatial.max_distance <= spatial.min_distance
            || spatial.max_distance > 1_000_000.0)
    {
        return Err("FoleyEvent spatial distances are invalid".into());
    }
    event.dsp.validate()?;
    if event.duration_ticks == 0 || event.duration_ticks > MAX_FOLEY_DURATION_TICKS {
        return Err("FoleyEvent duration_ticks must be in 1..=216000".into());
    }
    if event.age_ticks > event.duration_ticks {
        return Err("FoleyEvent age_ticks exceeds duration_ticks".into());
    }
    Ok(())
}

/// Deterministic checkpointed queue of active procedural foley events (`engine.foley_queue@1`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FoleyQueue {
    pub next_id: u64,
    pub events: Vec<FoleyEvent>,
}

impl FoleyQueue {
    /// Push a validated [`FoleyEvent`], assigning a monotonic deterministic ID.
    /// When the queue reaches [`MAX_FOLEY_EVENTS`], the oldest event is deterministically evicted.
    pub fn push(&mut self, mut event: FoleyEvent) -> Result<u64, String> {
        let next_id = self
            .next_id
            .checked_add(1)
            .filter(|id| *id <= SAFE_WIRE_U64)
            .ok_or("FoleyQueue id counter exhausted")?;
        event.id = next_id;
        event.pitch = normalize_zero(event.pitch);
        event.pitch_variation = normalize_zero(event.pitch_variation);
        event.intensity = normalize_zero(event.intensity);
        event.gain = normalize_zero(event.gain);
        if let Some(pos) = event.position.as_mut() {
            for v in pos.iter_mut() {
                *v = normalize_zero(*v);
            }
        }
        validate_foley_event(&event)?;
        if self.events.len() >= MAX_FOLEY_EVENTS {
            self.events.remove(0);
        }
        self.next_id = next_id;
        self.events.push(event);
        Ok(next_id)
    }

    /// Advance all active foley events by one fixed simulation tick and retire completed events.
    pub fn step(&mut self) {
        self.events.retain_mut(|event| {
            event.age_ticks = event.age_ticks.saturating_add(1);
            event.age_ticks < event.duration_ticks
        });
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn active_events(&self) -> &[FoleyEvent] {
        &self.events
    }
}

pub fn validate_foley_queue(queue: &FoleyQueue) -> Result<(), String> {
    if queue.next_id > SAFE_WIRE_U64 {
        return Err("FoleyQueue next_id exceeds safe wire integer range".into());
    }
    if queue.events.len() > MAX_FOLEY_EVENTS {
        return Err(format!(
            "FoleyQueue exceeds {MAX_FOLEY_EVENTS} active events"
        ));
    }
    for event in &queue.events {
        if event.id == 0 || event.id > queue.next_id {
            return Err("FoleyQueue event id out of sequence".into());
        }
        validate_foley_event(event)?;
    }
    Ok(())
}

fn foley_queue_hash_eligible(queue: &FoleyQueue) -> bool {
    queue.next_id <= SAFE_WIRE_U64
        && queue.events.iter().all(|e| {
            e.id <= SAFE_WIRE_U64
                && e.seed <= SAFE_WIRE_U64
                && f32_wire_safe(e.pitch)
                && f32_wire_safe(e.pitch_variation)
                && f32_wire_safe(e.intensity)
                && f32_wire_safe(e.gain)
                && e.position
                    .is_none_or(|p| p.iter().copied().all(f32_wire_safe))
                && match &e.sfx {
                    ProceduralSfx::Preset { .. } => true,
                    ProceduralSfx::Custom { recipe } => recipe_wire_eligible(recipe),
                }
        })
}

/// Opt-in plugin installing `engine.foley_queue@1` and its deterministic tick
/// aging system (`audio.foley`) without altering `FeaturesPlugin`'s default catalog.
#[derive(Clone, Copy, Debug, Default)]
pub struct FoleyPlugin;

impl Plugin for FoleyPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let already_registered = builder.catalog()["resources"]
            .as_object()
            .is_some_and(|r| r.contains_key(FOLEY_QUEUE));
        if !already_registered {
            builder.register_resource(FOLEY_QUEUE, FoleyQueue::default(), validate_foley_queue)?;
            builder.enable_runtime_resource_hash::<FoleyQueue>(
                FOLEY_QUEUE,
                foley_queue_hash_eligible,
            )?;
        }
        if !builder.has_tick_system("audio.foley") {
            builder.add_system(
                SystemDescriptor::new("audio.foley")
                    .reads(FOLEY_QUEUE)
                    .writes(FOLEY_QUEUE),
                step_foley_queue,
            )?;
        }
        builder.add_resource_gated_restore_validator::<FoleyQueue>(validate_foley_world);
        Ok(())
    }
}

fn step_foley_queue(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if world
        .resource::<FoleyQueue>()
        .is_none_or(|queue| queue.events.is_empty())
    {
        return Ok(());
    }
    if let Some(queue) = world.resource_mut::<FoleyQueue>() {
        queue.step();
    }
    Ok(())
}

fn validate_foley_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(queue) = world.resource::<FoleyQueue>() {
        validate_foley_queue(queue)?;
    }
    Ok(())
}

/// Trigger a fully configured [`FoleyEvent`] in the world's [`FoleyQueue`].
pub fn trigger_foley(world: &mut EngineWorld, event: FoleyEvent) -> Result<u64, String> {
    let queue = world
        .resource_mut::<FoleyQueue>()
        .ok_or("FoleyQueue resource is not registered; install FoleyPlugin")?;
    queue.push(event)
}

/// Trigger a built-in [`FoleyPreset`] in the world's [`FoleyQueue`].
pub fn trigger_foley_preset(
    world: &mut EngineWorld,
    preset: FoleyPreset,
    seed: u64,
    intensity: f32,
    position: Option<[f32; 3]>,
) -> Result<u64, String> {
    trigger_foley(world, FoleyEvent::preset(preset, seed, intensity, position))
}

/// Trigger a custom [`ProceduralSfxRecipe`] in the world's [`FoleyQueue`].
pub fn trigger_foley_custom(
    world: &mut EngineWorld,
    recipe: ProceduralSfxRecipe,
    seed: u64,
    intensity: f32,
    position: Option<[f32; 3]>,
) -> Result<u64, String> {
    trigger_foley(world, FoleyEvent::custom(recipe, seed, intensity, position))
}

/// Projected procedural foley voice ready for device rendering with resolved
/// acoustics (occlusion + room reverb).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedFoleyVoice {
    pub event: FoleyEvent,
    pub effective_gain: f32,
    pub spatial: Option<AudioSpatial>,
    pub dsp: AudioDsp,
    pub room: Option<AudioRoomFrame>,
}

/// Read-only device projection of active [`FoleyQueue`] events with optional
/// acoustic environment (occluders and rooms) applied.
#[derive(Clone, Debug, PartialEq)]
pub struct FoleyMixFrame {
    pub listener: Option<AudioListenerFrame>,
    pub voices: Vec<ProjectedFoleyVoice>,
}

/// Extract active procedural foley events from `world`, projecting any
/// `AudioOccluder` and `AudioRoom` acoustics when spatial metadata is present.
pub fn extract_foley_mix(
    world: &EngineWorld,
    listener: &AudioListenerFrame,
) -> Result<Option<FoleyMixFrame>, String> {
    let Some(queue) = world.resource::<FoleyQueue>() else {
        return Ok(None);
    };
    validate_foley_queue(queue)?;
    if queue.events.is_empty() {
        return Ok(Some(FoleyMixFrame {
            listener: Some(listener.clone()),
            voices: Vec::new(),
        }));
    }
    let mut voices = Vec::with_capacity(queue.events.len());
    for event in &queue.events {
        let mut gain = event.gain;
        let mut dsp = event.dsp.clone();
        let mut room = None;
        let spatial = if event.position.is_some() {
            Some(event.spatial.clone().unwrap_or(AudioSpatial {
                room_mask: 0,
                physics: None,
                occlusion_mask: 0,
                min_distance: 1.0,
                max_distance: 100.0,
                rolloff: crate::AudioRolloff::Inverse,
            }))
        } else {
            None
        };
        if let (Some(pos), Some(sp)) = (event.position, spatial.as_ref()) {
            crate::audio_mixer::project_voice_acoustics(
                world, listener, pos, sp, &mut gain, &mut dsp, &mut room,
            )?;
        }
        voices.push(ProjectedFoleyVoice {
            event: event.clone(),
            effective_gain: gain,
            spatial,
            dsp,
            room,
        });
    }
    Ok(Some(FoleyMixFrame {
        listener: Some(listener.clone()),
        voices,
    }))
}

// ---------------------------------------------------------------------------
// Zero-Allocation Pure-`libm` Deterministic Real-Time DSP Synthesizer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct BiquadFilter {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadFilter {
    fn new(cutoff_hz: f32, q: f32, sample_rate: f32, bandpass: bool) -> Self {
        let fc = cutoff_hz.clamp(20.0, sample_rate * 0.48);
        let q = q.clamp(0.25, 16.0);
        let w = std::f32::consts::TAU * fc / sample_rate;
        let s = libm::sinf(w);
        let c = libm::cosf(w);
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let inv_a0 = 1.0 / a0;
        if bandpass {
            Self {
                b0: alpha * inv_a0,
                b1: 0.0,
                b2: -alpha * inv_a0,
                a1: (-2.0 * c) * inv_a0,
                a2: (1.0 - alpha) * inv_a0,
                z1: 0.0,
                z2: 0.0,
            }
        } else {
            let b = (1.0 - c) * 0.5;
            Self {
                b0: b * inv_a0,
                b1: (1.0 - c) * inv_a0,
                b2: b * inv_a0,
                a1: (-2.0 * c) * inv_a0,
                a2: (1.0 - alpha) * inv_a0,
                z1: 0.0,
                z2: 0.0,
            }
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = flush_denormal(self.b1 * x - self.a1 * y + self.z2);
        self.z2 = flush_denormal(self.b2 * x - self.a2 * y);
        flush_denormal(y)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ModalResonator {
    active: bool,
    a1: f32,
    a2: f32,
    gain: f32,
    y1: f32,
    y2: f32,
}

impl ModalResonator {
    fn new(freq_hz: f32, decay_sec: f32, amplitude: f32, sample_rate: f32) -> Self {
        let max_freq = sample_rate * 0.45;
        if freq_hz < 20.0 || freq_hz >= max_freq || amplitude <= 0.0 {
            return Self::default();
        }
        let w = std::f32::consts::TAU * freq_hz / sample_rate;
        let tau = (decay_sec.max(0.002) * sample_rate).max(1.0);
        // -60 dB decay over `decay_sec` -> exp(-6.907755 / tau)
        let r = libm::expf(-6.907_755 / tau).clamp(0.0, 0.999_85);
        let a1 = 2.0 * r * libm::cosf(w);
        let a2 = -(r * r);
        // Normalize impulse peak amplitude to `amplitude`.
        let gain = amplitude * libm::sinf(w).abs().max(0.05) * (1.0 - r).clamp(0.002, 0.35) * 4.0;
        Self {
            active: true,
            a1,
            a2,
            gain,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, excitation: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let y = flush_denormal(self.gain * excitation + self.a1 * self.y1 + self.a2 * self.y2);
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Zero-allocation deterministic real-time DSP synthesizer for procedural foley & SFX.
///
/// Every sample is generated strictly with pinned `libm` math and fixed-size stack
/// state (no `Vec`, no heap allocations, no OS randomness), guaranteeing bit-identical
/// PCM output across native desktop, mobile, and WebAssembly targets.
#[derive(Clone, Debug)]
pub struct ProceduralSfxSynth {
    sample_rate: f32,
    total_frames: usize,
    frame: usize,
    rng_state: u64,
    // Noise stage
    noise_mix: f32,
    noise_env: f32,
    noise_decay_mul: f32,
    noise_filter_l: BiquadFilter,
    noise_filter_r: BiquadFilter,
    // Oscillator stage
    osc_mix: f32,
    osc_waveform: OscWaveform,
    osc_start_hz: f32,
    osc_end_hz: f32,
    osc_sweep_curve: f32,
    osc_phase: f32,
    // ADSR stage (in frames)
    attack_frames: usize,
    decay_frames: usize,
    release_start_frame: usize,
    release_frames: usize,
    sustain_level: f32,
    // Modal resonator bank (stack-allocated, zero heap)
    modal_mix: f32,
    modals_l: [ModalResonator; MAX_MODAL_PARTIALS],
    modals_r: [ModalResonator; MAX_MODAL_PARTIALS],
    modal_count: usize,
    // Output shaping
    intensity_gain: f32,
    drive: f32,
    stereo_width: f32,
}

impl ProceduralSfxSynth {
    /// Construct a zero-allocation synth directly from a built-in [`FoleyPreset`].
    pub fn from_preset(preset: FoleyPreset, seed: u64, intensity: f32, sample_rate: u32) -> Self {
        let recipe = preset.to_recipe();
        Self::from_recipe_tagged(
            &recipe,
            seed,
            preset.tag_id(),
            1.0,
            0.0,
            intensity,
            sample_rate,
        )
    }

    /// Construct a zero-allocation synth from a [`ProceduralSfx`] (preset or custom recipe).
    pub fn from_sfx(
        sfx: &ProceduralSfx,
        seed: u64,
        pitch: f32,
        pitch_variation: f32,
        intensity: f32,
        sample_rate: u32,
    ) -> Self {
        let recipe = sfx.to_recipe();
        Self::from_recipe_tagged(
            &recipe,
            seed,
            sfx.tag_id(),
            pitch,
            pitch_variation,
            intensity,
            sample_rate,
        )
    }

    /// Construct a zero-allocation synth from a custom [`ProceduralSfxRecipe`].
    pub fn from_recipe(
        recipe: &ProceduralSfxRecipe,
        seed: u64,
        pitch: f32,
        pitch_variation: f32,
        intensity: f32,
        sample_rate: u32,
    ) -> Self {
        Self::from_recipe_tagged(
            recipe,
            seed,
            0xC057_0001,
            pitch,
            pitch_variation,
            intensity,
            sample_rate,
        )
    }

    fn from_recipe_tagged(
        recipe: &ProceduralSfxRecipe,
        seed: u64,
        tag: u64,
        pitch: f32,
        pitch_variation: f32,
        intensity: f32,
        sample_rate: u32,
    ) -> Self {
        let sr_u32 = sample_rate.clamp(MIN_PROCEDURAL_SAMPLE_RATE, MAX_PROCEDURAL_SAMPLE_RATE);
        let sr = sr_u32 as f32;
        let duration = if recipe.duration_sec.is_finite() {
            recipe
                .duration_sec
                .clamp(MIN_PROCEDURAL_DURATION_SEC, MAX_PROCEDURAL_DURATION_SEC)
        } else {
            0.2
        };
        let total_frames = ((duration * sr) as usize).max(1);

        let base_seed = splitmix64(seed ^ tag.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let pitch_hash = splitmix64(base_seed ^ 0xA5A5_5A5A_1234_5678);
        let rng_state = splitmix64(base_seed ^ 0x517C_C1B7_2722_0A95).max(1);

        // Deterministic pitch jitter within [-pitch_variation, +pitch_variation] octaves.
        let p_var = if pitch_variation.is_finite() {
            pitch_variation.clamp(0.0, 0.5)
        } else {
            0.0
        };
        let p_base = if pitch.is_finite() {
            pitch.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let jitter_unit = (((pitch_hash >> 40) as f32) / ((1_u32 << 24) as f32)) * 2.0 - 1.0;
        let pitch_scale = (p_base * libm::powf(2.0, jitter_unit * p_var)).clamp(0.25, 4.0);

        let intensity_clamped = if intensity.is_finite() {
            intensity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Brightness scales slightly with impact intensity for natural foley response.
        let brightness = 0.72 + 0.28 * intensity_clamped;

        let noise_hz = (recipe.noise_filter_hz * pitch_scale * brightness).clamp(20.0, sr * 0.48);
        let noise_q = recipe.noise_q.clamp(0.25, 16.0);
        let noise_decay_samples = (recipe.noise_decay_sec.max(0.001) * sr).max(1.0);
        let noise_decay_mul = libm::expf(-4.605_17 / noise_decay_samples);

        let noise_filter_l = BiquadFilter::new(noise_hz, noise_q, sr, recipe.noise_bandpass);
        let noise_filter_r = BiquadFilter::new(
            (noise_hz * 1.035).clamp(20.0, sr * 0.48),
            noise_q,
            sr,
            recipe.noise_bandpass,
        );

        let attack_frames = ((recipe.envelope.attack_sec.max(0.0) * sr) as usize).min(total_frames);
        let decay_frames = ((recipe.envelope.decay_sec.max(0.0) * sr) as usize)
            .min(total_frames.saturating_sub(attack_frames));
        let release_frames = ((recipe.envelope.release_sec.max(0.0) * sr) as usize)
            .min(total_frames.saturating_sub(attack_frames));
        let release_start_frame = total_frames.saturating_sub(release_frames);

        let mut modals_l = [ModalResonator::default(); MAX_MODAL_PARTIALS];
        let mut modals_r = [ModalResonator::default(); MAX_MODAL_PARTIALS];
        let modal_count = recipe.modals.len().min(MAX_MODAL_PARTIALS);
        let width = recipe.stereo_width.clamp(0.0, 1.0);
        for (idx, partial) in recipe.modals.iter().take(modal_count).enumerate() {
            let f_l = partial.freq_hz * pitch_scale;
            // Subtle stereo detuning on right channel for physical spatial body.
            let detune = 1.0 + width * (if idx % 2 == 0 { 0.006 } else { -0.005 });
            let f_r = f_l * detune;
            modals_l[idx] = ModalResonator::new(f_l, partial.decay_sec, partial.amplitude, sr);
            modals_r[idx] = ModalResonator::new(f_r, partial.decay_sec, partial.amplitude, sr);
        }

        let osc_start_hz = (recipe.osc_start_hz * pitch_scale).clamp(10.0, sr * 0.45);
        let osc_end_hz = (recipe.osc_end_hz * pitch_scale).clamp(10.0, sr * 0.45);

        Self {
            sample_rate: sr,
            total_frames,
            frame: 0,
            rng_state,
            noise_mix: recipe.noise_mix.clamp(0.0, 1.0),
            noise_env: 1.0,
            noise_decay_mul,
            noise_filter_l,
            noise_filter_r,
            osc_mix: recipe.osc_mix.clamp(0.0, 1.0),
            osc_waveform: recipe.osc_waveform,
            osc_start_hz,
            osc_end_hz,
            osc_sweep_curve: recipe.osc_sweep_curve.clamp(0.1, 8.0),
            osc_phase: 0.0,
            attack_frames,
            decay_frames,
            release_start_frame,
            release_frames,
            sustain_level: recipe.envelope.sustain_level.clamp(0.0, 1.0),
            modal_mix: recipe.modal_mix.clamp(0.0, 1.0),
            modals_l,
            modals_r,
            modal_count,
            intensity_gain: intensity_clamped,
            drive: recipe.drive.clamp(0.25, 8.0),
            stereo_width: width,
        }
    }

    #[inline]
    pub fn total_frames(&self) -> usize {
        self.total_frames
    }

    #[inline]
    pub fn frames_rendered(&self) -> usize {
        self.frame
    }

    #[inline]
    pub fn is_finished(&self) -> bool {
        self.frame >= self.total_frames
    }

    /// Deterministically advance internal DSP state by `frames` (used on restore/seek).
    pub fn advance_frames(&mut self, frames: usize) {
        let target = frames.min(self.total_frames.saturating_sub(self.frame));
        for _ in 0..target {
            let _ = self.next_frame_stereo();
        }
    }

    #[inline(always)]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let mixed = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        // Uniform in [-1.0, 1.0] using top 24 bits.
        (((mixed >> 40) as f32) / ((1_u32 << 23) as f32)) - 1.0
    }

    #[inline(always)]
    fn adsr_value(&self, frame: usize) -> f32 {
        let base = if self.attack_frames > 0 && frame < self.attack_frames {
            frame as f32 / self.attack_frames as f32
        } else if self.decay_frames > 0 && frame < self.attack_frames + self.decay_frames {
            let t = (frame - self.attack_frames) as f32 / self.decay_frames as f32;
            1.0 + (self.sustain_level - 1.0) * t
        } else {
            self.sustain_level
        };
        if self.release_frames > 0 && frame >= self.release_start_frame {
            let r_t = ((frame - self.release_start_frame) as f32 / self.release_frames as f32)
                .clamp(0.0, 1.0);
            base * (1.0 - r_t)
        } else {
            base
        }
    }

    #[inline(always)]
    fn osc_sample(waveform: OscWaveform, phase: f32) -> f32 {
        match waveform {
            OscWaveform::Sine => libm::sinf(phase * std::f32::consts::TAU),
            OscWaveform::Triangle => {
                let t = phase * 4.0;
                if t < 1.0 {
                    t
                } else if t < 3.0 {
                    2.0 - t
                } else {
                    t - 4.0
                }
            }
            OscWaveform::Sawtooth => 2.0 * phase - 1.0,
            OscWaveform::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
        }
    }

    /// Synthesize one stereo frame `[left, right]` bounded strictly in `[-1.0, 1.0]`.
    #[inline]
    pub fn next_frame_stereo(&mut self) -> [f32; 2] {
        if self.frame >= self.total_frames || self.intensity_gain <= 0.0 {
            if self.frame < self.total_frames {
                self.frame += 1;
            }
            return [0.0, 0.0];
        }
        let idx = self.frame;
        self.frame += 1;

        let progress = (idx as f32) / (self.total_frames as f32);
        let white = self.next_noise();

        // 1. Filtered burst noise stage (with attack ramp for whoosh/grass).
        let noise_attack = if self.attack_frames > 8 && idx < self.attack_frames {
            idx as f32 / self.attack_frames as f32
        } else {
            1.0
        };
        let noise_l = if self.noise_mix > 0.0 {
            self.noise_filter_l.process(white) * self.noise_env * noise_attack
        } else {
            0.0
        };
        let noise_r = if self.noise_mix > 0.0 {
            if self.stereo_width > 0.0 {
                let white_r = self.next_noise();
                let mixed_r = white * (1.0 - self.stereo_width) + white_r * self.stereo_width;
                self.noise_filter_r.process(mixed_r) * self.noise_env * noise_attack
            } else {
                noise_l
            }
        } else {
            0.0
        };
        self.noise_env = flush_denormal(self.noise_env * self.noise_decay_mul);

        // 2. Pitch-swept oscillator with ADSR envelope.
        let osc_val = if self.osc_mix > 0.0 {
            let sweep_t = if self.osc_sweep_curve == 1.0 {
                progress
            } else {
                libm::powf(progress.max(0.0), self.osc_sweep_curve)
            };
            let freq = self.osc_start_hz + (self.osc_end_hz - self.osc_start_hz) * sweep_t;
            let s = Self::osc_sample(self.osc_waveform, self.osc_phase);
            self.osc_phase += freq / self.sample_rate;
            if self.osc_phase >= 1.0 {
                self.osc_phase -= (self.osc_phase as u32) as f32;
            }
            s * self.adsr_value(idx)
        } else {
            0.0
        };

        // 3. Modal resonator bank excited by sharp initial impulse + early noise transient.
        let mut modal_l = 0.0_f32;
        let mut modal_r = 0.0_f32;
        if self.modal_mix > 0.0 && self.modal_count > 0 {
            let impulse = if idx == 0 {
                1.0
            } else if idx < 12 {
                white * 0.18 * (1.0 - idx as f32 / 12.0)
            } else {
                0.0
            };
            for i in 0..self.modal_count {
                modal_l += self.modals_l[i].process(impulse);
                if self.stereo_width > 0.0 {
                    modal_r += self.modals_r[i].process(impulse);
                }
            }
            if self.stereo_width <= 0.0 {
                modal_r = modal_l;
            }
        }

        // 4. Sum stages, apply intensity + smooth tail fade-out, drive, and soft-clipping limiter.
        let fade_frames = (self.total_frames / 20)
            .clamp(16, 256)
            .min(self.total_frames);
        let tail_fade = if idx >= self.total_frames - fade_frames {
            (self.total_frames - idx) as f32 / fade_frames as f32
        } else {
            1.0
        };

        let raw_l = (noise_l * self.noise_mix + osc_val * self.osc_mix + modal_l * self.modal_mix)
            * self.intensity_gain
            * tail_fade;
        let raw_r = (noise_r * self.noise_mix + osc_val * self.osc_mix + modal_r * self.modal_mix)
            * self.intensity_gain
            * tail_fade;

        let out_l = flush_denormal(libm::tanhf(raw_l * self.drive)).clamp(-1.0, 1.0);
        let out_r = flush_denormal(libm::tanhf(raw_r * self.drive)).clamp(-1.0, 1.0);
        [normalize_zero(out_l), normalize_zero(out_r)]
    }

    /// Synthesize one mono sample bounded strictly in `[-1.0, 1.0]`.
    #[inline]
    pub fn next_sample_mono(&mut self) -> f32 {
        let [l, r] = self.next_frame_stereo();
        normalize_zero(flush_denormal((l + r) * 0.5).clamp(-1.0, 1.0))
    }

    /// Fill `out` with stereo frames using zero heap allocations. Returns frames written.
    pub fn render_stereo_block(&mut self, out: &mut [[f32; 2]]) -> usize {
        let remaining = self.total_frames.saturating_sub(self.frame);
        let count = remaining.min(out.len());
        for slot in &mut out[..count] {
            *slot = self.next_frame_stereo();
        }
        count
    }

    /// Fill `out` with mono samples using zero heap allocations. Returns samples written.
    pub fn render_mono_block(&mut self, out: &mut [f32]) -> usize {
        let remaining = self.total_frames.saturating_sub(self.frame);
        let count = remaining.min(out.len());
        for slot in &mut out[..count] {
            *slot = self.next_sample_mono();
        }
        count
    }
}

/// Deterministically synthesize a complete mono PCM waveform in `[-1.0, 1.0]`
/// for any built-in [`FoleyPreset`]. Bit-identical across native and wasm32 hosts.
pub fn synthesize_foley_pcm(
    preset: FoleyPreset,
    seed: u64,
    intensity: f32,
    sample_rate: u32,
) -> Vec<f32> {
    let mut synth = ProceduralSfxSynth::from_preset(preset, seed, intensity, sample_rate);
    let mut out = vec![0.0_f32; synth.total_frames()];
    synth.render_mono_block(&mut out);
    out
}

/// Deterministically synthesize a complete stereo PCM waveform in `[-1.0, 1.0]`
/// for any built-in [`FoleyPreset`]. Bit-identical across native and wasm32 hosts.
pub fn synthesize_foley_stereo_pcm(
    preset: FoleyPreset,
    seed: u64,
    intensity: f32,
    sample_rate: u32,
) -> Vec<[f32; 2]> {
    let mut synth = ProceduralSfxSynth::from_preset(preset, seed, intensity, sample_rate);
    let mut out = vec![[0.0_f32; 2]; synth.total_frames()];
    synth.render_stereo_block(&mut out);
    out
}

/// Deterministically synthesize a complete mono PCM waveform in `[-1.0, 1.0]`
/// for a custom [`ProceduralSfxRecipe`].
pub fn synthesize_recipe_pcm(
    recipe: &ProceduralSfxRecipe,
    seed: u64,
    pitch: f32,
    pitch_variation: f32,
    intensity: f32,
    sample_rate: u32,
) -> Vec<f32> {
    let mut synth = ProceduralSfxSynth::from_recipe(
        recipe,
        seed,
        pitch,
        pitch_variation,
        intensity,
        sample_rate,
    );
    let mut out = vec![0.0_f32; synth.total_frames()];
    synth.render_mono_block(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_model::Scene;
    use std::collections::BTreeMap;

    fn empty_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "f0000000-0000-4000-8000-000000000001".into(),
            label: "Foley test".into(),
            entities: BTreeMap::new(),
        }
    }

    #[test]
    fn all_13_presets_synthesize_finite_bounded_non_silent_bit_exact_pcm() {
        assert_eq!(FoleyPreset::ALL.len(), 13);
        for &preset in &FoleyPreset::ALL {
            let pcm_a = synthesize_foley_pcm(preset, 42, 0.85, 48_000);
            let pcm_b = synthesize_foley_pcm(preset, 42, 0.85, 48_000);
            assert!(!pcm_a.is_empty(), "{preset:?} produced empty PCM");
            assert_eq!(
                pcm_a.len(),
                pcm_b.len(),
                "{preset:?} length mismatch across runs"
            );
            let mut peak = 0.0_f32;
            let mut energy = 0.0_f64;
            for (i, (&a, &b)) in pcm_a.iter().zip(pcm_b.iter()).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "{preset:?} bit mismatch at frame {i}"
                );
                assert!(a.is_finite(), "{preset:?} non-finite sample at frame {i}");
                assert!(
                    (-1.0..=1.0).contains(&a),
                    "{preset:?} sample {a} out of [-1, 1] at frame {i}"
                );
                peak = peak.max(a.abs());
                energy += f64::from(a) * f64::from(a);
            }
            assert!(peak > 0.02, "{preset:?} peak {peak} too quiet / silent");
            assert!(energy > 1e-3, "{preset:?} total energy {energy} too low");
        }
    }

    #[test]
    fn custom_recipe_validation_and_seed_variation() {
        let mut recipe = FoleyPreset::Laser.to_recipe();
        validate_procedural_sfx_recipe(&recipe).unwrap();

        let a = synthesize_recipe_pcm(&recipe, 7, 1.0, 0.25, 1.0, 44_100);
        let b = synthesize_recipe_pcm(&recipe, 8, 1.0, 0.25, 1.0, 44_100);
        assert_ne!(a, b, "different seeds with pitch variation should differ");

        recipe.duration_sec = 0.0;
        assert!(validate_procedural_sfx_recipe(&recipe).is_err());
    }

    #[test]
    fn foley_plugin_queue_ticks_retires_and_roundtrips_checkpoint() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FoleyPlugin).unwrap();
        let engine = builder.build(empty_scene(), 1).unwrap();

        let mut engine = engine
            .edited_candidate(|world| {
                let id = trigger_foley_preset(
                    world,
                    FoleyPreset::UiClick,
                    99,
                    0.9,
                    Some([2.0, 0.5, -3.0]),
                )?;
                assert_eq!(id, 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<FoleyQueue>()
                .unwrap()
                .events
                .len(),
            1
        );

        engine.step(InputState::default()).unwrap();
        let checkpoint = engine.checkpoint().unwrap();

        let mut restored_builder = EngineBuilder::new();
        restored_builder.add_plugin(FoleyPlugin).unwrap();
        let mut restored = restored_builder.build(empty_scene(), 1).unwrap();
        restored.restore(checkpoint).unwrap();
        assert_eq!(
            engine.world().resource::<FoleyQueue>(),
            restored.world().resource::<FoleyQueue>()
        );

        for _ in 0..20 {
            engine.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
        }
        assert!(
            engine
                .world()
                .resource::<FoleyQueue>()
                .unwrap()
                .events
                .is_empty(),
            "completed foley events should retire automatically"
        );
        assert_eq!(engine.state_hash().unwrap(), restored.state_hash().unwrap());
    }
}
