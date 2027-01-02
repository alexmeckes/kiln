//! Deterministic sound admission, mixing and music. Device clocks never drive gameplay.
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
#[path = "audio_rooms.rs"]
mod rooms;
pub use rooms::{AUDIO_ROOM, AudioReflection, AudioRoom, AudioRoomFrame};
#[path = "audio_environment.rs"]
mod environment;
#[path = "audio_physics.rs"]
mod physics;
pub use physics::{AudioPhysics2dQuery, AudioPhysics3dQuery, AudioPhysicsRay, AudioPhysicsSample};
#[path = "audio_mixer_presentation.rs"]
mod presentation;
pub use environment::{
    AUDIO_LISTENER, AUDIO_OCCLUDER, AudioCompressor, AudioDsp, AudioListener, AudioListenerFrame,
    AudioOccluder, AudioReverb,
};
#[path = "audio_mixer_preview.rs"]
mod preview;
#[path = "audio_mixer_runtime.rs"]
mod runtime;
#[path = "audio_mixer_validation.rs"]
mod validation;
pub use presentation::{audio_spatial_gain, extract_audio_mix};
pub use preview::{AudioMixerPreview, AudioPreviewCommand, preview_audio_mixer};
pub(crate) use runtime::{initialize, play_cue_on_state, update, update_parallel};
pub use runtime::{
    inspect_audio_cue, play_cue, set_audio_bus, set_audio_bus_flags, set_audio_mixer_paused,
    set_music_state, stop_audio_voice,
};
pub(crate) use validation::validate_world;
pub use validation::{audio_mixer_source_hash, validate_audio_mixer, validate_audio_mixer_state};
pub const AUDIO_MIXER: &str = "engine.audio_mixer@1";
pub const AUDIO_MIXER_STATE: &str = "engine.audio_mixer_state@1";
/// Derived from the mixer. Cue and music helpers refresh it when the mixer changed.
pub const AUDIO_SOURCE_CACHE: &str = "engine.audio_source_cache@1";
pub const MAX_AUDIO_VOICES: usize = 64;
pub const MAX_AUDIO_DECISIONS: usize = 128;
pub const MAX_AUDIO_DURATION: u32 = 216000;
fn is_zero_mask(value: &u16) -> bool {
    *value == 0
}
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
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioPhysicsDimension {
    Xy,
    #[default]
    Xyz,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioPhysicsOcclusion {
    pub dimension: AudioPhysicsDimension,
    pub memberships: u32,
    pub filter: u32,
    pub gain: f32,
    pub low_pass_hz: f32,
}
impl Default for AudioPhysicsOcclusion {
    fn default() -> Self {
        Self {
            dimension: AudioPhysicsDimension::Xyz,
            memberships: u32::MAX,
            filter: u32::MAX,
            gain: 0.4,
            low_pass_hz: 1200.,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioPhysicsHit {
    pub entity: String,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioSpatial {
    #[serde(default, skip_serializing_if = "is_zero_mask")]
    pub room_mask: u16,
    #[serde(default)]
    pub physics: Option<AudioPhysicsOcclusion>,
    #[serde(default)]
    pub occlusion_mask: u16,
    pub min_distance: f32,
    pub max_distance: f32,
    #[serde(default)]
    pub rolloff: AudioRolloff,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SoundCue {
    /// Independent source-clock speed; None retains pitch-coupled resampling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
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
    #[serde(default = "gain_range")]
    pub pitch: [f32; 2],
    #[serde(default)]
    pub dsp: AudioDsp,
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
    pub position_fraction: u8,
    pub pitch_q8: u16,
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
/// Immediate read-only observation; it reserves nothing and consumes no random
/// variation index or decision receipt. Another command can change admission.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioCueAdmission {
    pub reason: AudioDecisionReason,
    pub stolen_voice: Option<u64>,
}
impl AudioCueAdmission {
    pub fn accepted(&self) -> bool {
        matches!(
            self.reason,
            AudioDecisionReason::Accepted | AudioDecisionReason::Stolen
        )
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_q8: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<AudioRoomFrame>,
    pub physics_hit: Option<AudioPhysicsHit>,
    pub physics_scope: Option<String>,
    pub dsp: AudioDsp,
    pub occlusion_gain: f32,
    pub occluders: Vec<String>,
    pub id: u64,
    pub cue: String,
    pub asset: String,
    pub bus: String,
    pub position_ticks: u32,
    pub position_fraction: u8,
    pub pitch_q8: u16,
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
    pub listener: Option<AudioListenerFrame>,
    pub mixer: String,
    pub source_hash: String,
    /// Device continuity is opt-in through a persistent mixer root.
    pub persistent_root: bool,
    pub clock: u64,
    pub paused: bool,
    pub voices: Vec<AudioMixVoice>,
    pub buses: BTreeMap<String, f32>,
}

pub(crate) fn project_voice_acoustics(
    world: &engine_core::EngineWorld,
    listener: &AudioListenerFrame,
    position: [f32; 3],
    spatial: &AudioSpatial,
    gain: &mut f32,
    dsp: &mut AudioDsp,
    room: &mut Option<AudioRoomFrame>,
) -> Result<(), String> {
    environment::project_single_voice(world, listener, position, spatial, gain, dsp)?;
    rooms::project_single_voice(world, listener, position, spatial, dsp, room)?;
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(
        AUDIO_SOURCE_CACHE,
        runtime::AudioSourceCache::default(),
        |_| Ok(()),
    )?;
    builder
        .enable_runtime_resource_hash::<runtime::AudioSourceCache>(AUDIO_SOURCE_CACHE, |_| true)?;
    environment::register(builder)?;
    rooms::register(builder)?;
    builder.register_component::<AudioMixer>(AUDIO_MIXER,json!({
        "description":"One bounded deterministic mixer per scene. Game cue requests precede features.audio_mixer. Private seeded variations never consume gameplay RNG. Music layers share a clock; browser output cannot affect admission or simulation.",
        "limits":{"mixers":1,"buses":16,"cues":128,"variants_per_cue":16,"voices":64,"duck_rules":16,"music_layers":16,"music_states":32,"duration_ticks":216000},
        "fields":{"seed":"u32 default 0","voice_limit":"1..64 default 64","buses":"map name to {parent?:name,gain:0..4 default1,mute?:bool,solo?:bool}; master is sole root","cues":"map name to {variants:[{asset:sha256,duration_ticks:1..216000,weight:1..1000 default1,gain:0..4 default1}],bus,priority:i16,concurrency:1..64 default8,cooldown_ticks:0..216000,looped?:bool,gain:[min,max]0..4 default[1,1],pitch:[min,max]0.5..2 quantized1/256 default[1,1],speed?:0.5..2 independent source speed quantized1/256 (effect clips<=300ticks; no streams/music),dsp?:{reverb?:{impulse?:short immutable audio SHA256 (<=2s, no streams; generated decay/damping/seed must stay defaults),wet:0..1,decay_seconds:0.05..2,pre_delay_seconds:0..0.1,damping:0..1,seed:u32}; total reverb cue concurrency<=8,low_pass_hz:20..20000,high_pass_hz:20..20000,compressor?:{threshold_db:-100..0,ratio:1..20,attack:0..1,release:0..1,knee_db:0..40}},spatial?:{min_distance,max_distance,rolloff:linear|inverse,occlusion_mask:u16 default0,room_mask:u16 default0 (requires explicit listener; exclusive with cue reverb; counts toward8 convolution concurrency),physics?:{dimension:xy|xyz,memberships:u32,filter:u32,gain:0..1,low_pass_hz:20..20000}; physics requires matching plugin and explicit listener}}","ducks":"array {source_bus,target_bus,gain:0..1,attack_ticks,release_ticks}; descendants contribute, logical nonzero voice activity triggers","music":"optional {layers:map name->{cue},states:map name->map layer->gain,initial_state,autoplay}; single-variant equal-duration nonspatial loop cues"}
    }),validate_audio_mixer)?;
    // Every authored variant is a dependency, including cues that never play.
    builder.register_component_asset_references(
        AUDIO_MIXER,
        vec![
            AssetReferenceDeclaration::new(
                AssetKind::Audio,
                vec![
                    AssetPathSegment::field("cues"),
                    AssetPathSegment::object_values(128),
                    AssetPathSegment::field("variants"),
                    AssetPathSegment::array_items(16),
                    AssetPathSegment::field("asset"),
                ],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Audio,
                vec![
                    AssetPathSegment::field("cues"),
                    AssetPathSegment::object_values(128),
                    AssetPathSegment::optional_field("dsp"),
                    AssetPathSegment::optional_field("reverb"),
                    AssetPathSegment::optional_field("impulse"),
                ],
            ),
        ],
    )?;
    builder
        .model_registry_mut()
        .replace_live_component_validator::<AudioMixer>(
            AUDIO_MIXER,
            validation::validate_live_audio_mixer,
            Some(validation::validate_live_audio_mixer_assets),
        )?;
    builder.enable_runtime_component_validation::<AudioMixer>(
        AUDIO_MIXER,
        validation::audio_mixer_wire_eligible,
    )?;
    builder.enable_runtime_component_hash::<AudioMixer>(AUDIO_MIXER)?;
    builder.register_component::<AudioMixerState>(AUDIO_MIXER_STATE,json!({"scope":"runtime","requires":[AUDIO_MIXER],"description":"Source hash, bounded voice pool, independent request counter, bus/duck ramps, cooldowns, bounded decision receipts and synchronized current/pending music. Complete checkpoint identity and clocks validated against source."}),validate_audio_mixer_state)?;
    builder.enable_runtime_component_validation::<AudioMixerState>(
        AUDIO_MIXER_STATE,
        validation::audio_mixer_state_wire_eligible,
    )?;
    builder.enable_runtime_component_hash::<AudioMixerState>(AUDIO_MIXER_STATE)?;
    // The mixer, acoustics and game validators can all inspect the same
    // immutable source. Keep pair admission and source hashing independent.
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<AudioMixer>(AUDIO_MIXER)?;
    registry.cache_component_decode::<AudioMixerState>(AUDIO_MIXER_STATE)?;
    registry.register_context_scene_validator(
        "engine.audio_mixer.scene@1",
        validation::validate_scene,
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.audio_mixer.scene@1",
        &[],
        &[],
        Some(&[AUDIO_MIXER]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<AudioMixer>(
        "engine.audio_mixer.scene@1",
        AUDIO_MIXER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<AudioMixerState>(
        "engine.audio_mixer.scene@1",
        AUDIO_MIXER_STATE,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.audio_mixer.scene@1",
        &[AUDIO_MIXER, AUDIO_MIXER_STATE],
        &[],
        false,
        false,
    )?;
    Ok(())
}
