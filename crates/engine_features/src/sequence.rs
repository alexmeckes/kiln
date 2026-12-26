//! Reusable scene sequences. Tracks own explicitly registered properties, while
//! clocks, captured blend bases and cue delivery remain authoritative Rust state.
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub use crate::sequence_targets::{SequenceTarget, SequenceValue};
#[path = "sequence_runtime.rs"]
mod runtime;
#[path = "sequence_validation.rs"]
mod validation;
pub(crate) use runtime::{initialize, update_parallel, update_sequence};
pub use runtime::{
    last_sequence_cues, pause_sequence, play_sequence, play_sequence_section, sample_sequence,
    seek_sequence, set_sequence_weight, skip_sequence,
};
pub(crate) use validation::validate_world;
pub use validation::{
    sequence_source_hash, validate_sequence, validate_sequence_cues, validate_sequence_state,
};

pub const SEQUENCE: &str = "engine.sequence@1";
pub const SEQUENCE_STATE: &str = "engine.sequence_state@1";
pub const SEQUENCE_CUES: &str = "engine.sequence_cues@1";
pub const MAX_SEQUENCES: usize = 64;
pub const MAX_SEQUENCE_TRACKS: usize = 64;
pub const MAX_SEQUENCE_KEYS: usize = 4096;
pub const MAX_SEQUENCE_CUES: usize = 128;
pub const MAX_SEQUENCE_DURATION: u32 = 216000;
/// Includes every owner's initial entry plus loop boundary cues in one tick.
pub const MAX_SEQUENCE_DELIVERIES: usize = 16384;

fn enabled() -> bool {
    true
}
fn one() -> f32 {
    1.
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sequence {
    pub duration_ticks: u32,
    #[serde(default = "enabled")]
    pub autoplay: bool,
    #[serde(default)]
    pub looped: bool,
    #[serde(default)]
    pub tracks: Vec<SequenceTrack>,
    #[serde(default)]
    pub sections: BTreeMap<String, SequenceSection>,
    #[serde(default)]
    pub cues: Vec<SequenceCue>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceTrack {
    pub target: SequenceTarget,
    pub keys: Vec<SequenceKeyframe>,
    /// Override strength against the once-captured base, never the last frame.
    #[serde(default = "one")]
    pub weight: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceKeyframe {
    pub tick: u32,
    pub value: SequenceValue,
    /// Easing on the interval leaving this key. The final key's easing is unused.
    #[serde(default)]
    pub easing: SequenceEasing,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SequenceEasing {
    #[default]
    Linear,
    Step,
    EaseIn,
    EaseOut,
    SmoothStep,
    BackIn {
        #[serde(default = "default_overshoot")]
        overshoot: f32,
    },
    BackOut {
        #[serde(default = "default_overshoot")]
        overshoot: f32,
    },
    BackInOut {
        #[serde(default = "default_overshoot")]
        overshoot: f32,
    },
    Spring {
        #[serde(default = "default_oscillations")]
        oscillations: u8,
        #[serde(default = "default_damping")]
        damping: u8,
    },
}
fn default_overshoot() -> f32 {
    1.70158
}
fn default_oscillations() -> u8 {
    2
}
fn default_damping() -> u8 {
    3
}
impl SequenceEasing {
    pub fn validate(self) -> Result<(), String> {
        let valid = match self {
            Self::BackIn { overshoot }
            | Self::BackOut { overshoot }
            | Self::BackInOut { overshoot } => {
                overshoot.is_finite() && (0. ..=6.).contains(&overshoot)
            }
            Self::Spring {
                oscillations,
                damping,
            } => (1..=8).contains(&oscillations) && (1..=8).contains(&damping),
            _ => true,
        };
        if valid {
            Ok(())
        } else {
            Err("Easing requires overshoot 0..6, oscillations and damping 1..8".into())
        }
    }
    pub fn sample(self, factor: f32) -> f32 {
        // Preserve legacy step semantics. Authored end keys/completed tweens
        // publish exact endpoints without sampling their outgoing curve.
        if self == Self::Step {
            return 0.;
        }
        if factor <= 0. {
            return 0.;
        }
        if factor >= 1. {
            return 1.;
        }
        let back_in = |t: f32, s: f32| t * t * ((s + 1.) * t - s);
        let back_out = |t: f32, s: f32| {
            let u = t - 1.;
            1. + u * u * ((s + 1.) * u + s)
        };
        match self {
            Self::Linear => factor,
            Self::Step => 0.,
            Self::EaseIn => factor * factor,
            Self::EaseOut => factor * (2. - factor),
            Self::SmoothStep => factor * factor * (3. - 2. * factor),
            Self::BackIn { overshoot } => back_in(factor, overshoot),
            Self::BackOut { overshoot } => back_out(factor, overshoot),
            Self::BackInOut { overshoot } => {
                if factor < 0.5 {
                    0.5 * back_in(2. * factor, overshoot)
                } else {
                    0.5 + 0.5 * back_out(2. * factor - 1., overshoot)
                }
            }
            Self::Spring {
                oscillations,
                damping,
            } => {
                let mut envelope = 1.;
                for _ in 0..damping {
                    envelope *= 1. - factor;
                }
                let frequency = core::f32::consts::PI * (f32::from(oscillations) + 0.5);
                1. - envelope * libm::cosf(frequency * factor)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SequenceSection {
    pub start_tick: u32,
    pub end_tick: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceCue {
    pub tick: u32,
    pub action: SequenceCueKind,
}

/// Trail intent only. Cues never synthesize sampled points at skipped timeline
/// positions; the trail system records the final solved pose on its actual tick.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequenceTrailControl {
    Play,
    Pause,
    Stop,
    Restart,
    Break,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SequenceCueKind {
    Marker {
        name: String,
    },
    Audio {
        entity_id: String,
        cue: String,
        #[serde(default = "one")]
        gain: f32,
        #[serde(default)]
        position: Option<[f32; 3]>,
    },
    Particles {
        entity_id: String,
        count: u32,
        #[serde(default)]
        position: Option<[f32; 3]>,
    },
    GpuParticles {
        entity_id: String,
        control: crate::gpu_particles::GpuParticleControl,
    },
    Trail {
        entity_id: String,
        control: SequenceTrailControl,
    },
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequenceSeekCues {
    /// Scrubbing never produces audio, particles, trail controls or gameplay markers.
    #[default]
    Suppress,
    /// Deliver cues in (old, destination], only for a forward seek.
    DeliverForward,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceState {
    pub source_hash: String,
    pub playing: bool,
    pub position_ticks: u32,
    pub cycles: u64,
    pub section: Option<String>,
    pub weight: f32,
    /// Aligned with source tracks; immutable after first initialization.
    pub bases: Vec<SequenceValue>,
    /// Entry cues are deferred to the first playing fixed tick, including tick 0.
    pub entry_pending: bool,
    pub delivered_cues: u64,
}

/// Authoritative ordered receipts, independent of the bounded diagnostic event
/// ring. Consumers scheduled after sequences filter this producer tick against
/// world.tick(); snapshots taken after a step have world.tick() == tick + 1.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceCueFrame {
    pub tick: u64,
    pub deliveries: Vec<SequenceCueDelivery>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SequenceCueDelivery {
    pub owner: String,
    pub cue_index: u32,
    pub sequence_tick: u32,
    pub cycle: u64,
    pub action: SequenceCueKind,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let targets = builder
        .extension::<crate::sequence_targets::SequenceTargetRegistry>()
        .ok_or("Sequence target registry must be registered before sequences")?
        .clone();
    // Entity-reference declarations use concrete JSON pointers, not wildcard
    // paths. Declaring every bounded slot keeps prefab and layer remapping exact.
    let entity_references: Vec<String> = (0..MAX_SEQUENCE_TRACKS)
        .map(|index| format!("/tracks/{index}/target/entity_id"))
        .chain((0..MAX_SEQUENCE_CUES).map(|index| format!("/cues/{index}/action/entity_id")))
        .collect();
    builder.register_resource(
        SEQUENCE_CUES,
        SequenceCueFrame::default(),
        validate_sequence_cues,
    )?;
    builder.register_component::<Sequence>(SEQUENCE, json!({
        "description":"Reusable fixed-tick scene sequence. Properties have one sequence owner. Tracks override captured initial values with explicit weights; they never accumulate sampled values. Cues run before particle/audio/trail/GPU intent resolution, in tick then authored order. Trail controls change intent/history only; the trail consumer samples once at the final solved pose, never at skipped cue positions.",
        "entity_references":entity_references,
        "cue_stream":{"resource":SEQUENCE_CUES,"maximum_per_tick":MAX_SEQUENCE_DELIVERIES,"consumer":"Read after features.sequence and filter frame.tick == world.tick(); retained older frames are history, while GameEvent is diagnostic only"},
        "limits":{"sequences":MAX_SEQUENCES,"tracks":MAX_SEQUENCE_TRACKS,"keys":MAX_SEQUENCE_KEYS,"cues":MAX_SEQUENCE_CUES,"sections":32,"duration_ticks":MAX_SEQUENCE_DURATION},
        "fields":{
            "duration_ticks":"integer 1..216000",
            "autoplay":"boolean default true", "looped":"boolean default false",
            "tracks":"array {target:{entity_id:UUID,property:registered name,parameter?:string},keys:[{tick,value:{type:scalar|vec2|vec3|vec4|quaternion,value:number|array},easing?:linear|step|ease_in|ease_out|smooth_step|{back_in|back_out|back_in_out:{overshoot?:0..6}}|{spring:{oscillations?:1..8,damping?:1..8}}}],weight?:0..1}; unique target, first key tick0, increasing ticks",
            "sections":"map name -> {start_tick,end_tick}; bounded nonempty ranges, overlapping sections permitted",
            "cues":"array {tick,action:{kind:marker,name} | {kind:audio,entity_id,cue,gain?:0..4,position?:world XYZ} | {kind:particles,entity_id,count:1..8192,position?:world XYZ} | {kind:trail,entity_id,control:play|pause|stop|restart|break} | {kind:gpu_particles,entity_id,control:{kind:burst,count:1..8192}|{kind:drain|stop|restart}}}; same-tick source order is significant; restart clears trail history and increments an existing generation; GPU finite controls preflight the ordered queue and sample births only at the final fixed-tick pose"
        }
    }), validate_sequence)?;
    builder.register_component::<SequenceState>(SEQUENCE_STATE, json!({
        "scope":"runtime","requires":[SEQUENCE],
        "description":"Source-bound clock, selected section, global weight, per-track captured bases and entry/cue counters. Restore validates property output against exact deterministic resampling. Paused and completed sequences retain property ownership."
    }), validate_sequence_state)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.sequence.scene@1", move |context| {
            validation::validate_scene(context, &targets)
        })?;
    Ok(())
}
