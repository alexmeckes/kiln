//! Deterministic sound admission, mixing and music. Device clocks never drive gameplay.
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
#[path = "audio_mixer_presentation.rs"]
mod presentation;
#[path = "audio_mixer_preview.rs"]
mod preview;
#[path = "audio_mixer_runtime.rs"]
mod runtime;
#[path = "audio_mixer_validation.rs"]
mod validation;
pub use presentation::{audio_spatial_gain, extract_audio_mix};
pub use preview::{AudioMixerPreview, AudioPreviewCommand, preview_audio_mixer};
pub(crate) use runtime::{initialize, update};
pub use runtime::{
    play_cue, set_audio_bus, set_audio_bus_flags, set_audio_mixer_paused, set_music_state,
    stop_audio_voice,
};
pub(crate) use validation::validate_world;
pub use validation::{audio_mixer_source_hash, validate_audio_mixer, validate_audio_mixer_state};
pub const AUDIO_MIXER: &str = "engine.audio_mixer@1";
pub const AUDIO_MIXER_STATE: &str = "engine.audio_mixer_state@1";
pub const MAX_AUDIO_VOICES: usize = 64;
pub const MAX_AUDIO_DECISIONS: usize = 128;
pub const MAX_AUDIO_DURATION: u32 = 216000;
fn one() -> f32 {
    1.
}
fn weight() -> u32 {
    1
}
fn voices() -> u32 {
    64
}
fn concurrency() -> u32 {
    8
}
fn gain_range() -> [f32; 2] {
    [1.; 2]
}
fn enabled() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioBus {
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "one")]
    pub gain: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SoundVariant {
    pub asset: String,
    pub duration_ticks: u32,
    #[serde(default = "weight")]
    pub weight: u32,
    #[serde(default = "one")]
    pub gain: f32,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioRolloff {
    #[default]
    Linear,
    Inverse,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioSpatial {
    pub min_distance: f32,
    pub max_distance: f32,
    #[serde(default)]
    pub rolloff: AudioRolloff,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SoundCue {
    pub variants: Vec<SoundVariant>,
    pub bus: String,
    #[serde(default)]
    pub priority: i16,
    #[serde(default = "concurrency")]
    pub concurrency: u32,
    #[serde(default)]
    pub cooldown_ticks: u32,
    #[serde(default)]
    pub looped: bool,
    #[serde(default = "gain_range")]
    pub gain: [f32; 2],
    #[serde(default)]
    pub spatial: Option<AudioSpatial>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioDuck {
    pub source_bus: String,
    pub target_bus: String,
    pub gain: f32,
    pub attack_ticks: u32,
    pub release_ticks: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MusicLayer {
    pub cue: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MusicScore {
    pub layers: BTreeMap<String, MusicLayer>,
    pub states: BTreeMap<String, BTreeMap<String, f32>>,
    pub initial_state: String,
    #[serde(default = "enabled")]
    pub autoplay: bool,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioMixer {
    #[serde(default)]
    pub seed: u32,
    #[serde(default = "voices")]
    pub voice_limit: u32,
    pub buses: BTreeMap<String, AudioBus>,
    pub cues: BTreeMap<String, SoundCue>,
    #[serde(default)]
    pub ducks: Vec<AudioDuck>,
    #[serde(default)]
    pub music: Option<MusicScore>,
}
impl AudioMixer {
    /// Call only after source validation establishes a complete, acyclic bus tree.
    fn bus_descends_from(&self, bus: &str, ancestor: &str) -> bool {
        let mut cursor = Some(bus);
        while let Some(key) = cursor {
            if key == ancestor {
                return true;
            }
            cursor = self.buses[key].parent.as_deref();
        }
        false
    }
}

/// Integer-clock linear ramp. Its origin is retained so restoration uses exactly
/// the same arithmetic as uninterrupted playback, including mid-fade retargeting.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioFade {
    pub from: f32,
    pub target: f32,
    pub elapsed: u32,
    pub duration: u32,
}
impl AudioFade {
    pub fn constant(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            elapsed: 0,
            duration: 0,
        }
    }
    pub fn value(&self) -> f32 {
        if self.duration == 0 || self.elapsed == self.duration {
            self.target
        } else {
            self.from + (self.target - self.from) * (self.elapsed as f32 / self.duration as f32)
        }
    }
    pub(super) fn retarget(&mut self, target: f32, duration: u32) {
        *self = Self {
            from: self.value(),
            target,
            elapsed: 0,
            duration,
        };
    }
    pub(super) fn step(&mut self) {
        self.elapsed = self.elapsed.saturating_add(1).min(self.duration);
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioBusState {
    pub gain: AudioFade,
    pub mute: bool,
    pub solo: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioVoice {
    pub id: u64,
    pub cue: String,
    pub variant: u32,
    pub request: u64,
    pub play_gain: f32,
    pub random_gain: f32,
    pub position_ticks: u32,
    pub started_clock: u64,
    pub position: Option<[f32; 3]>,
    pub music_layer: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioDecisionReason {
    Accepted,
    Cooldown,
    Concurrency,
    VoiceLimit,
    Stolen,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AudioDecision {
    pub request: u64,
    pub clock: u64,
    pub cue: String,
    pub reason: AudioDecisionReason,
    pub voice: Option<u64>,
    pub stolen_voice: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MusicTransition {
    pub state: String,
    pub at_clock: u64,
    pub fade_ticks: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MusicState {
    pub current: String,
    pub playing: bool,
    pub pending: Option<MusicTransition>,
    pub layers: BTreeMap<String, AudioFade>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioMixerState {
    pub source_hash: String,
    pub clock: u64,
    pub paused: bool,
    pub next_voice_id: u64,
    pub request_counter: u64,
    pub buses: BTreeMap<String, AudioBusState>,
    pub ducks: Vec<AudioFade>,
    pub voices: Vec<AudioVoice>,
    pub cooldowns: BTreeMap<String, u64>,
    pub decisions: Vec<AudioDecision>,
    pub music: Option<MusicState>,
}
impl AudioMixerState {
    /// Pair validation guarantees that every reserved voice has a matching layer.
    fn voice_layer_gain(&self, voice: &AudioVoice) -> f32 {
        voice
            .music_layer
            .as_ref()
            .map_or(1., |key| self.music.as_ref().unwrap().layers[key].value())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioPlayOptions {
    pub position: Option<[f32; 3]>,
    pub gain: f32,
}
impl Default for AudioPlayOptions {
    fn default() -> Self {
        Self {
            position: None,
            gain: 1.,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioMixVoice {
    pub id: u64,
    pub cue: String,
    pub asset: String,
    pub bus: String,
    pub position_ticks: u32,
    pub duration_ticks: u32,
    pub looped: bool,
    pub gain: f32,
    pub position: Option<[f32; 3]>,
    pub spatial: Option<AudioSpatial>,
    pub music_layer: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioMixFrame {
    pub mixer: String,
    pub clock: u64,
    pub paused: bool,
    pub voices: Vec<AudioMixVoice>,
    pub buses: BTreeMap<String, f32>,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AudioMixer>(AUDIO_MIXER,json!({
        "description":"One bounded deterministic mixer per scene. Game cue requests precede features.audio_mixer. Private seeded variations never consume gameplay RNG. Music layers share a clock; browser output cannot affect admission or simulation.",
        "limits":{"mixers":1,"buses":16,"cues":128,"variants_per_cue":16,"voices":64,"duck_rules":16,"music_layers":16,"music_states":32,"duration_ticks":216000},
        "fields":{"seed":"u32 default 0","voice_limit":"1..64 default 64","buses":"map name to {parent?:name,gain:0..4 default1,mute?:bool,solo?:bool}; master is sole root","cues":"map name to {variants:[{asset:sha256,duration_ticks:1..216000,weight:1..1000 default1,gain:0..4 default1}],bus,priority:i16,concurrency:1..64 default8,cooldown_ticks:0..216000,looped?:bool,gain:[min,max]0..4 default[1,1],spatial?:{min_distance,max_distance,rolloff:linear|inverse}}","ducks":"array {source_bus,target_bus,gain:0..1,attack_ticks,release_ticks}; descendants contribute, logical nonzero voice activity triggers","music":"optional {layers:map name->{cue},states:map name->map layer->gain,initial_state,autoplay}; single-variant equal-duration nonspatial loop cues"}
    }),validate_audio_mixer)?;
    // Every authored variant is a dependency, including cues that never play.
    builder.register_component_asset_references(
        AUDIO_MIXER,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Audio,
            vec![
                AssetPathSegment::field("cues"),
                AssetPathSegment::object_values(128),
                AssetPathSegment::field("variants"),
                AssetPathSegment::array_items(16),
                AssetPathSegment::field("asset"),
            ],
        )],
    )?;
    builder.register_component::<AudioMixerState>(AUDIO_MIXER_STATE,json!({"scope":"runtime","requires":[AUDIO_MIXER],"description":"Source hash, bounded voice pool, independent request counter, bus/duck ramps, cooldowns, bounded decision receipts and synchronized current/pending music. Complete checkpoint identity and clocks validated against source."}),validate_audio_mixer_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.audio_mixer.scene@1", validation::validate_scene)?;
    Ok(())
}
