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
pub(crate) use runtime::{initialize, update, update_sequence};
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequenceEasing {
    #[default]
    Linear,
    Step,
    EaseIn,
    EaseOut,
    SmoothStep,
}
impl SequenceEasing {
    pub fn sample(self, factor: f32) -> f32 {
        match self {
            Self::Linear => factor,
            Self::Step => 0.,
            Self::EaseIn => factor * factor,
            Self::EaseOut => factor * (2. - factor),
            Self::SmoothStep => factor * factor * (3. - 2. * factor),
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
        "description":"Reusable fixed-tick scene sequence. Properties have one sequence owner. Tracks override captured initial values with explicit weights; they never accumulate sampled values. Cues run before particle/audio/trail resolution, in tick then authored order. Trail controls change intent/history only; the trail consumer samples once at the final solved pose, never at skipped cue positions.",
        "entity_references":entity_references,
        "cue_stream":{"resource":SEQUENCE_CUES,"maximum_per_tick":MAX_SEQUENCE_DELIVERIES,"consumer":"Read after features.sequence and filter frame.tick == world.tick(); retained older frames are history, while GameEvent is diagnostic only"},
        "limits":{"sequences":MAX_SEQUENCES,"tracks":MAX_SEQUENCE_TRACKS,"keys":MAX_SEQUENCE_KEYS,"cues":MAX_SEQUENCE_CUES,"sections":32,"duration_ticks":MAX_SEQUENCE_DURATION},
        "fields":{
            "duration_ticks":"integer 1..216000",
            "autoplay":"boolean default true", "looped":"boolean default false",
            "tracks":"array {target:{entity_id:UUID,property:registered name,parameter?:string},keys:[{tick,value:{type:scalar|vec2|vec3|vec4|quaternion,value:number|array},easing?:linear|step|ease_in|ease_out|smooth_step}],weight?:0..1}; unique target, first key tick0, increasing ticks",
            "sections":"map name -> {start_tick,end_tick}; bounded nonempty ranges, overlapping sections permitted",
            "cues":"array {tick,action:{kind:marker,name} | {kind:audio,entity_id,cue,gain?:0..4,position?:world XYZ} | {kind:particles,entity_id,count:1..8192,position?:world XYZ} | {kind:trail,entity_id,control:play|pause|stop|restart|break}}; same-tick source order is significant; restart clears trail history and increments an existing generation"
        }
    }), validate_sequence)?;
    builder.register_component::<SequenceState>(SEQUENCE_STATE, json!({
        "scope":"runtime","requires":[SEQUENCE],
        "description":"Source-bound clock, selected section, global weight, per-track captured bases and entry/cue counters. Restore validates property output against exact deterministic resampling. Paused and completed sequences retain property ownership."
    }), validate_sequence_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.sequence.scene@1", move |scene| {
            validation::validate_scene(scene, &targets)
        })?;
    Ok(())
}
