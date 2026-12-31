//! Bounded native device projection of the existing Rust audio transport.
//!
//! Simulation owns voice admission, clocks, gain and pitch. This adapter only
//! decodes immutable clips and renders their resolved intent through CPAL. Its
//! callback counters and sample phase are observations, never save authority.
#![forbid(unsafe_code)]
pub mod capabilities;
mod decode;
mod dsp;
mod mixer;
pub mod procedural_sfx;
mod reverb;
mod streaming;
pub use mixer::PreparedAudio;
use mixer::{Clip, Mixer, Pcm, VoiceIntent};
pub use procedural_sfx::{
    FoleyPreset, ProceduralSfx, ProceduralSfxRecipe, ProceduralSfxSynth, synthesize_foley_pcm,
    synthesize_foley_stereo_pcm, synthesize_recipe_pcm,
};

#[cfg(feature = "output")]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use engine_core::EngineWorld;
use engine_features::{
    AUDIO_MIXER, AUDIO_SOURCE, AudioListener, AudioListenerFrame, AudioMixer, AudioRolloff,
    AudioSource, AudioSpatial, AudioState, FoleyQueue, audio_spatial_gain, extract_audio_mix,
    extract_foley_mix, follow_camera_view,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
#[cfg(any(feature = "output", test))]
use std::fmt::{Display, Write};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub const MAX_NATIVE_AUDIO_VOICES: usize = 64;
pub const MAX_NATIVE_STREAM_VOICES: usize = 16;
pub const MAX_NATIVE_AUDIO_STREAMS: usize = 128;
pub use crate::capabilities::{MAX_NATIVE_AUDIO_ASSETS, MAX_NATIVE_AUDIO_BYTES};
#[cfg(any(feature = "output", test))]
const MAX_DEVICE_ERROR_BYTES: usize = 512;
pub const AUDIO_CAPACITY_ERROR: &str = "Native audio resident budget exceeded";

/// The same complete clip admission without opening an OS audio device. Export
/// verification uses this to reject unsupported dormant content before shipping.
#[derive(Default)]
pub struct NativeAudioAssets {
    clips: BTreeMap<String, Arc<Clip>>,
    reserved_bytes: usize,
}

/// Pre-validated audio clip metadata prepared off the main thread during
/// multi-core package startup without retaining dormant PCM.
pub struct PreparedMetadataClip {
    clip: Arc<Clip>,
}

impl PreparedMetadataClip {
    /// Whether this prepared metadata clip describes a rolling multi-segment audio stream.
    #[inline]
    pub fn is_stream(&self) -> bool {
        self.clip.stream.is_some()
    }
}

impl NativeAudioAssets {
    pub fn insert_asset(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        insert_clip(&mut self.clips, &mut self.reserved_bytes, id, bytes)
    }

    /// Validate an audio payload's SHA-256 and codec headers without mutating
    /// `NativeAudioAssets`, enabling deterministic parallel startup preparation.
    pub fn prepare_metadata_clip(id: &str, bytes: &[u8]) -> Result<PreparedMetadataClip, String> {
        if format!("{:x}", Sha256::digest(bytes)) != id {
            return Err("Native audio asset SHA256 does not match its immutable ID".into());
        }
        let info = crate::capabilities::audio_metadata(
            bytes,
            cfg!(any(target_os = "android", target_os = "ios")),
        )?;
        let stream = if info.codec == "stream" {
            Some(engine_assets::audio::AudioStream::parse(bytes).map_err(|error| error.message)?)
        } else {
            None
        };
        // Inspection validates the complete encoded stream without allocating a
        // PCM vector only to discard it during dormant package admission.
        let clip = Clip {
            samples: Pcm::F32(Vec::new()),
            sample_rate: info.sample_rate,
            channels: info.channels as usize,
            frames: info.frames as usize,
            reserved_bytes: stream.as_ref().map_or(0, |_| bytes.len()),
            stream,
        };
        Ok(PreparedMetadataClip {
            clip: Arc::new(clip),
        })
    }

    pub fn insert_prepared_metadata(
        &mut self,
        id: &str,
        prepared: PreparedMetadataClip,
    ) -> Result<(), String> {
        if !self.clips.contains_key(id)
            && (self.clips.len() >= MAX_NATIVE_AUDIO_ASSETS
                || (prepared.clip.stream.is_some()
                    && self
                        .clips
                        .values()
                        .filter(|clip| clip.stream.is_some())
                        .count()
                        >= MAX_NATIVE_AUDIO_STREAMS))
        {
            return Err("Native audio metadata exceeds asset/stream count bounds".into());
        }
        self.clips.insert(id.into(), prepared.clip);
        Ok(())
    }

    /// Complete codec validation without retaining dormant PCM after export
    /// admission. Device workers later decode only owned scene resources.
    pub fn insert_metadata_asset(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        let prepared = Self::prepare_metadata_clip(id, bytes)?;
        self.insert_prepared_metadata(id, prepared)
    }

    pub fn validate_scene(&self, scene: &engine_model::Scene, fixed_dt: f64) -> Result<(), String> {
        validate_tick_duration(fixed_dt)?;
        for entity in scene.entities.values() {
            if let Some(value) = entity.components.get(AUDIO_MIXER) {
                let mixer: AudioMixer =
                    serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                validate_mixer(&self.clips, &mixer, fixed_dt, &mut Skips::strict())?;
            }
            if let Some(value) = entity.components.get(AUDIO_SOURCE) {
                let source: AudioSource =
                    serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                validate_source(&self.clips, &source, fixed_dt, &mut Skips::strict())?;
            }
        }
        Ok(())
    }

    pub fn validate_world(&self, world: &EngineWorld, fixed_dt: f64) -> Result<(), String> {
        prepare(&self.clips, world, fixed_dt, false).map(|_| ())
    }
}

/// F5: the projection of a world on a device whose clips may be missing. A voice, cue variant or
/// source whose clip is not loaded is skipped and its id recorded, instead of failing the
/// projection. Strict projection (desktop's `sync`, `prepare`, admission) keeps its errors.
pub(crate) struct Skips {
    lenient: bool,
    ids: BTreeSet<String>,
}
impl Skips {
    fn strict() -> Self {
        Self {
            lenient: false,
            ids: BTreeSet::new(),
        }
    }
    fn lenient() -> Self {
        Self {
            lenient: true,
            ids: BTreeSet::new(),
        }
    }
    /// The loaded clip, or `None` for a skipped one; a strict projection errors instead.
    fn clip<'a>(
        &mut self,
        clips: &'a BTreeMap<String, Arc<Clip>>,
        asset: &str,
    ) -> Result<Option<&'a Arc<Clip>>, String> {
        match clips.get(asset) {
            Some(clip) => Ok(Some(clip)),
            None if self.lenient => {
                self.ids.insert(asset.to_owned());
                Ok(None)
            }
            None => Err(format!("Native audio clip {asset} was not preloaded")),
        }
    }
}

/// CPU-only immutable PCM prepared on a resource worker.
pub struct PreparedClip {
    id: String,
    clip: Arc<Clip>,
}
impl PreparedClip {
    pub fn decode(id: &str, bytes: &[u8]) -> Result<Self, String> {
        let mut clips = BTreeMap::new();
        let mut reserved = 0;
        insert_clip(&mut clips, &mut reserved, id, bytes)?;
        Ok(Self {
            id: id.into(),
            clip: clips.remove(id).ok_or("Missing decoded clip")?,
        })
    }
    pub fn bytes(&self) -> usize {
        self.clip.reserved_bytes
    }
}

#[derive(Default)]
struct Counters {
    callbacks: AtomicU64,
    nonzero_samples: AtomicU64,
    output_frames: AtomicU64,
    callback_contentions: AtomicU64,
    device_errors: AtomicU64,
    last_device_error: Mutex<Option<String>>,
}

impl Counters {
    #[cfg(any(feature = "output", test))]
    fn report_device_error(&self, error: impl Display) {
        self.device_errors.fetch_add(1, Ordering::Relaxed);
        // This is CPAL's error callback, separate from the PCM callback. Keep
        // only the latest bounded message, and never wait on a host reader.
        if let Ok(mut latest) = self.last_device_error.try_lock() {
            let mut message = BoundedDeviceError(String::with_capacity(MAX_DEVICE_ERROR_BYTES));
            let _ = write!(&mut message, "{error}");
            *latest = Some(message.0);
        }
    }

    fn take_error_notice(&self, already_reported: &mut bool) -> Option<String> {
        if *already_reported || self.device_errors.load(Ordering::Relaxed) == 0 {
            return None;
        }
        *already_reported = true;
        Some(
            self.last_device_error
                .lock()
                .ok()
                .and_then(|message| message.clone())
                .unwrap_or_else(|| "Native output device reported a stream error".into()),
        )
    }
}

#[cfg(any(feature = "output", test))]
struct BoundedDeviceError(String);
#[cfg(any(feature = "output", test))]
impl std::fmt::Write for BoundedDeviceError {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let available = MAX_DEVICE_ERROR_BYTES.saturating_sub(self.0.len());
        let mut end = text.len().min(available);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.0.push_str(&text[..end]);
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeAudioStats {
    pub stream_segment_crossings: u64,
    pub stream_underrun_frames: u64,
    pub streamed_voices: usize,
    pub buffered_segments: usize,
    pub buffered_segment_bytes: usize,
    pub callbacks: u64,
    pub nonzero_samples: u64,
    pub output_frames: u64,
    pub callback_contentions: u64,
    pub device_errors: u64,
    pub last_device_error: Option<String>,
    pub voices: usize,
    pub cached_assets: usize,
    pub reserved_bytes: usize,
    pub sample_rate: u32,
    pub channels: u16,
    pub device: String,
}

pub struct NativeAudio {
    // Keep the stream alive for as long as its callback state. Drop stops output.
    #[cfg(feature = "output")]
    _stream: cpal::Stream,
    mixer: Arc<Mutex<Mixer>>,
    counters: Arc<Counters>,
    clips: BTreeMap<String, Arc<Clip>>,
    reserved_bytes: usize,
    sample_rate: u32,
    channels: u16,
    device: String,
    error_reported: bool,
    mixer_has_voices: bool,
    /// Transient cache key for idle-audio `sync` fast-path:
    /// `(world_instance_id, world_swap_epoch, audio_mutation_epoch, fixed_dt_bits, paused)`.
    /// Only populated when `mixer_has_voices == false`; never skips live playback.
    last_idle_sync_key: Option<(u64, u64, u64, u64, bool)>,
}

impl NativeAudio {
    /// Open the actual default OS output device. Unavailable/unsupported output
    /// is an explicit error, never a silent null device presented as acceptance.
    #[cfg(feature = "output")]
    pub fn open() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("No native audio output device is available")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        if !(1..=2).contains(&config.channels()) || !(8000..=192000).contains(&config.sample_rate())
        {
            return Err("Native audio output requires mono/stereo at 8–192 kHz".into());
        }
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let counters = Arc::new(Counters::default());
        let stream_config = config.config();
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => {
                output_stream::<f32>(&device, &stream_config, &mixer, &counters)
            }
            cpal::SampleFormat::F64 => {
                output_stream::<f64>(&device, &stream_config, &mixer, &counters)
            }
            cpal::SampleFormat::I16 => {
                output_stream::<i16>(&device, &stream_config, &mixer, &counters)
            }
            cpal::SampleFormat::I32 => {
                output_stream::<i32>(&device, &stream_config, &mixer, &counters)
            }
            cpal::SampleFormat::U16 => {
                output_stream::<u16>(&device, &stream_config, &mixer, &counters)
            }
            other => Err(format!("Native audio output format {other} is unsupported")),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self {
            _stream: stream,
            mixer,
            counters,
            clips: BTreeMap::new(),
            reserved_bytes: 0,
            sample_rate: stream_config.sample_rate,
            channels: stream_config.channels,
            device: device.id().map_err(|e| e.to_string())?.to_string(),
            error_reported: false,
            mixer_has_voices: false,
            last_idle_sync_key: None,
        })
    }

    /// Open the actual default OS output device. Unavailable/unsupported output
    /// is an explicit error, never a silent null device presented as acceptance.
    #[cfg(not(feature = "output"))]
    pub fn open() -> Result<Self, String> {
        Err("Native audio output requires the `output` feature".into())
    }

    /// Render interleaved f32 audio frames directly from the mixer without an OS output stream.
    pub fn render_chunk_f32(&self, data: &mut [f32], channels: usize, output_rate: u32) -> u64 {
        let Ok(mut mixer) = self.mixer.try_lock() else {
            data.fill(0.0);
            return 0;
        };
        mixer.render_chunk(data, channels, output_rate)
    }

    /// Preload before world admission. SHA256 and the shared complete-file audio
    /// validator run before decoding or publishing into the bounded cache.
    pub fn insert_asset(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        self.insert_prepared(PreparedClip::decode(id, bytes)?)
    }

    pub fn insert_prepared(&mut self, clip: PreparedClip) -> Result<(), String> {
        if self.clips.contains_key(&clip.id) {
            return Ok(());
        }
        if self.clips.len() >= MAX_NATIVE_AUDIO_ASSETS {
            return Err("Native audio asset count exceeded".into());
        }
        if self.resident_bytes()? + clip.bytes() > MAX_NATIVE_AUDIO_BYTES {
            return Err(AUDIO_CAPACITY_ERROR.into());
        }
        if clip.clip.stream.is_some()
            && self
                .clips
                .values()
                .filter(|clip| clip.stream.is_some())
                .count()
                >= MAX_NATIVE_AUDIO_STREAMS
        {
            return Err("Native audio exceeds 128 stream manifests".into());
        }
        self.reserved_bytes += clip.bytes();
        self.clips.insert(clip.id, clip.clip);
        self.last_idle_sync_key = None;
        Ok(())
    }
    pub fn has_voices(&self) -> bool {
        self.mixer_has_voices
    }
    pub fn resident_bytes(&self) -> Result<usize, String> {
        if !self.mixer_has_voices {
            return Ok(self.reserved_bytes);
        }
        let mut resident = BTreeMap::new();
        for clip in self.clips.values() {
            resident.insert(Arc::as_ptr(clip) as usize, clip.reserved_bytes);
        }
        let mixer = self
            .mixer
            .lock()
            .map_err(|_| "Native audio callback state is poisoned")?;
        for (voice, _) in mixer.positions() {
            resident.insert(Arc::as_ptr(&voice.clip) as usize, voice.clip.reserved_bytes);
            for segment in &voice.segments {
                resident.insert(
                    Arc::as_ptr(&segment.clip) as usize,
                    segment.clip.reserved_bytes,
                );
            }
        }
        Ok(resident.values().sum())
    }
    pub fn retain_assets(&mut self, ids: &std::collections::BTreeSet<String>) {
        self.clips.retain(|id, _| ids.contains(id));
        self.reserved_bytes = self.clips.values().map(|c| c.reserved_bytes).sum();
        self.last_idle_sync_key = None;
    }
    pub fn resource_bytes(&self, id: &str) -> usize {
        self.clips.get(id).map_or(0, |c| c.reserved_bytes)
    }

    /// Check dormant variants as well as currently playing sources. Unsupported
    /// authored audio must be rejected at admission, not discovered mid-level.
    pub fn validate_world(&self, world: &EngineWorld, fixed_dt: f64) -> Result<(), String> {
        self.prepare(world, fixed_dt, false).map(|_| ())
    }

    pub fn prepare(
        &self,
        world: &EngineWorld,
        fixed_dt: f64,
        paused: bool,
    ) -> Result<PreparedAudio, String> {
        let frame = prepare_at_rate(&self.clips, world, fixed_dt, paused, self.sample_rate)?;
        for voice in &frame.voices {
            if voice.clip.stream.is_some() && voice.position < voice.end {
                let first = voice.position.floor() as usize;
                let next = if first + 1 < voice.end.ceil() as usize {
                    first + 1
                } else if voice.looped {
                    0
                } else {
                    first
                };
                if voice.sample(first, 0).is_none() || voice.sample(next, 0).is_none() {
                    return Err("Native audio stream current segment is not resident".into());
                }
            }
        }
        Ok(frame)
    }

    /// Publish a previously prepared projection. Call reset before committing a
    /// restored or replaced world so old device phase cannot leak into the save.
    pub fn commit(&mut self, frame: PreparedAudio) -> Result<(), String> {
        self.last_idle_sync_key = None;
        if frame.voices.is_empty() && frame.procedural_voices.is_empty() && !self.mixer_has_voices {
            return Ok(());
        }
        let retired = {
            let mut mixer = self
                .mixer
                .lock()
                .map_err(|_| "Native audio callback state is poisoned")?;
            let retired = mixer.apply(frame);
            self.mixer_has_voices = !mixer.is_empty();
            retired
        };
        drop(retired);
        Ok(())
    }

    pub fn sync(&mut self, world: &EngineWorld, fixed_dt: f64, paused: bool) -> Result<(), String> {
        let has_foley = world
            .resource::<FoleyQueue>()
            .is_some_and(|queue| !queue.events.is_empty());
        let idle_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.audio_mutation_epoch(),
            fixed_dt.to_bits(),
            paused,
        );
        if !has_foley && !self.mixer_has_voices && self.last_idle_sync_key == Some(idle_key) {
            if let Some(message) = self.counters.take_error_notice(&mut self.error_reported) {
                eprintln!(
                    "Native audio output failed: {message}. Further errors remain in audio diagnostics."
                );
            }
            return Ok(());
        }
        self.last_idle_sync_key = None;
        self.sync_with(world, fixed_dt, paused, &mut Skips::strict())?;
        if !has_foley && !self.mixer_has_voices {
            self.last_idle_sync_key = Some(idle_key);
        }
        Ok(())
    }

    /// MobileCore's sync (F5): every voice whose clip is not loaded is silent for this frame, and
    /// its id is returned. It keeps no state, so `reopen()` and a re-admission lose nothing; the
    /// voice plays on the first sync after the clip arrives.
    pub fn sync_lenient(
        &mut self,
        world: &EngineWorld,
        fixed_dt: f64,
        paused: bool,
    ) -> Result<BTreeSet<String>, String> {
        self.last_idle_sync_key = None;
        let mut skips = Skips::lenient();
        self.sync_with(world, fixed_dt, paused, &mut skips)?;
        Ok(skips.ids)
    }

    fn sync_with(
        &mut self,
        world: &EngineWorld,
        fixed_dt: f64,
        paused: bool,
        skips: &mut Skips,
    ) -> Result<(), String> {
        if let Some(message) = self.counters.take_error_notice(&mut self.error_reported) {
            // Report once per stream so a disconnected device cannot flood the
            // log. Full error count/latest diagnostic remain inspectable. Audio
            // failure never advances, pauses or otherwise changes game state.
            eprintln!(
                "Native audio output failed: {message}. Further errors remain in audio diagnostics."
            );
        }
        // A rolling stream miss is a device underrun, not failed world admission.
        // Admission uses strict prepare above; normal playback recovers when the
        // worker publishes PCM without mutating or stopping logical transport.
        let frame = prepare_with(
            &self.clips,
            world,
            fixed_dt,
            paused,
            self.sample_rate,
            skips,
        )?;
        self.commit(frame)
    }

    /// An audio interruption: clear the mixer and pause the stream. The simulation is not
    /// involved; `play` or `reopen` brings output back.
    pub fn silence(&mut self) -> Result<(), String> {
        self.reset()?;
        #[cfg(feature = "output")]
        {
            self._stream.pause().map_err(|e| e.to_string())
        }
        #[cfg(not(feature = "output"))]
        {
            Ok(())
        }
    }

    /// Resume a paused stream.
    pub fn play(&self) -> Result<(), String> {
        #[cfg(feature = "output")]
        {
            self._stream.play().map_err(|e| e.to_string())
        }
        #[cfg(not(feature = "output"))]
        {
            Ok(())
        }
    }

    /// Restart output on the current default route (it may differ in rate or channels): a fresh
    /// stream and mixer, keeping the decoded clips. On failure `self` is unchanged.
    pub fn reopen(&mut self) -> Result<(), String> {
        let mut fresh = Self::open()?;
        fresh.clips = std::mem::take(&mut self.clips);
        fresh.reserved_bytes = self.reserved_bytes;
        *self = fresh;
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), String> {
        self.last_idle_sync_key = None;
        let retired = {
            let mut mixer = self
                .mixer
                .lock()
                .map_err(|_| "Native audio callback state is poisoned")?;
            self.mixer_has_voices = false;
            mixer.clear()
        };
        drop(retired);
        Ok(())
    }

    pub fn stats(&self) -> NativeAudioStats {
        let read = |value: &AtomicU64| value.load(Ordering::Relaxed);
        let (
            stream_segment_crossings,
            stream_underrun_frames,
            (streamed_voices, buffered_segments, buffered_segment_bytes),
            voices,
            reserved_bytes,
        ) = match self.mixer.lock() {
            Ok(mixer) => {
                let mut resident = BTreeMap::new();
                for clip in self.clips.values() {
                    resident.insert(Arc::as_ptr(clip) as usize, clip.reserved_bytes);
                }
                for (voice, _) in mixer.positions() {
                    resident.insert(Arc::as_ptr(&voice.clip) as usize, voice.clip.reserved_bytes);
                    for segment in &voice.segments {
                        resident.insert(
                            Arc::as_ptr(&segment.clip) as usize,
                            segment.clip.reserved_bytes,
                        );
                    }
                }
                (
                    mixer.segment_crossings,
                    mixer.underrun_frames,
                    mixer.stream_stats(),
                    mixer.len(),
                    resident.values().sum(),
                )
            }
            Err(_) => (0, 0, (0, 0, 0), 0, MAX_NATIVE_AUDIO_BYTES),
        };
        NativeAudioStats {
            stream_segment_crossings,
            stream_underrun_frames,
            streamed_voices,
            buffered_segments,
            buffered_segment_bytes,
            callbacks: read(&self.counters.callbacks),
            nonzero_samples: read(&self.counters.nonzero_samples),
            output_frames: read(&self.counters.output_frames),
            callback_contentions: read(&self.counters.callback_contentions),
            device_errors: read(&self.counters.device_errors),
            last_device_error: self
                .counters
                .last_device_error
                .lock()
                .ok()
                .and_then(|message| message.clone()),
            voices,
            cached_assets: self.clips.len(),
            reserved_bytes,
            sample_rate: self.sample_rate,
            channels: self.channels,
            device: self.device.clone(),
        }
    }
}

fn insert_clip(
    clips: &mut BTreeMap<String, Arc<Clip>>,
    reserved_bytes: &mut usize,
    id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if bytes.len() > engine_assets::audio::MAX_AUDIO_BYTES {
        return Err("Native audio asset exceeds 32 MiB encoded bound".into());
    }
    if format!("{:x}", Sha256::digest(bytes)) != id {
        return Err("Native audio asset SHA256 does not match its immutable ID".into());
    }
    if clips.contains_key(id) {
        return Ok(());
    }
    if clips.len() >= MAX_NATIVE_AUDIO_ASSETS {
        return Err("Native audio cache exceeds 1024 assets".into());
    }
    crate::capabilities::audio_bytes(bytes)?;
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        let stream = engine_assets::audio::AudioStream::parse(bytes).map_err(|e| e.message)?;
        if clips.values().filter(|clip| clip.stream.is_some()).count() >= MAX_NATIVE_AUDIO_STREAMS {
            return Err("Native audio exceeds 128 stream manifests".into());
        }
        if bytes.len() > MAX_NATIVE_AUDIO_BYTES - *reserved_bytes {
            return Err("Native audio stream metadata exceeds resident budget".into());
        }
        let clip = Clip {
            samples: Pcm::F32(Vec::new()),
            sample_rate: stream.sample_rate,
            channels: stream.channels as usize,
            frames: stream.frames() as usize,
            reserved_bytes: bytes.len(),
            stream: Some(stream),
        };
        *reserved_bytes += bytes.len();
        clips.insert(id.into(), Arc::new(clip));
        return Ok(());
    }
    let info = engine_assets::audio::inspect_audio(bytes).map_err(|e| e.message)?;
    let reservation = usize::try_from(info.resident_bytes()).map_err(|e| e.to_string())?;
    if reservation > MAX_NATIVE_AUDIO_BYTES - *reserved_bytes {
        return Err("Native audio decoded/reserved cache exceeds 128 MiB".into());
    }
    let (decoded, samples) = decode::decode(bytes)?;
    if decoded != info
        || samples.len() as u64 != info.frames * u64::from(info.channels)
        || samples.bytes() != reservation
    {
        return Err("Native audio decoder disagrees with its inspected frame count".into());
    }
    let clip = Clip {
        stream: None,
        samples,
        sample_rate: info.sample_rate,
        channels: info.channels as usize,
        frames: info.frames as usize,
        reserved_bytes: reservation,
    };
    *reserved_bytes += clip.reserved_bytes;
    clips.insert(id.into(), Arc::new(clip));
    Ok(())
}

#[cfg(test)]
fn validate_world(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
) -> Result<(), String> {
    validate_world_with(clips, world, fixed_dt, &mut Skips::strict())
}

fn validate_world_with(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
    skips: &mut Skips,
) -> Result<(), String> {
    validate_tick_duration(fixed_dt)?;
    if world.has_component_type::<AudioMixer>() {
        for (_, mixer) in world.iter::<AudioMixer>() {
            validate_mixer(clips, mixer, fixed_dt, skips)?;
        }
    }
    if world.has_component_type::<AudioSource>() {
        for (_, source) in world.iter::<AudioSource>() {
            validate_source(clips, source, fixed_dt, skips)?;
        }
    }
    Ok(())
}

fn validate_tick_duration(fixed_dt: f64) -> Result<(), String> {
    if !fixed_dt.is_finite() || fixed_dt <= 0. || fixed_dt > 1. {
        return Err("Native audio needs a finite fixed tick duration in (0,1] seconds".into());
    }
    Ok(())
}

fn validate_mixer(
    clips: &BTreeMap<String, Arc<Clip>>,
    source: &AudioMixer,
    fixed_dt: f64,
    skips: &mut Skips,
) -> Result<(), String> {
    for (name, cue) in &source.cues {
        crate::capabilities::audio_cue(name, cue)?;
        for variant in &cue.variants {
            let Some(clip) = skips.clip(clips, &variant.asset)? else {
                continue;
            };
            duration_end(clip, Some(f64::from(variant.duration_ticks) * fixed_dt))?;
        }
    }
    Ok(())
}

fn validate_source(
    clips: &BTreeMap<String, Arc<Clip>>,
    source: &AudioSource,
    fixed_dt: f64,
    skips: &mut Skips,
) -> Result<(), String> {
    let Some(clip) = skips.clip(clips, &source.asset)? else {
        return Ok(());
    };
    duration_end(
        clip,
        source
            .duration_ticks
            .map(|ticks| f64::from(ticks) * fixed_dt),
    )?;
    Ok(())
}

fn duration_end(clip: &Clip, seconds: Option<f64>) -> Result<f64, String> {
    let end =
        crate::capabilities::audio_duration_end(clip.frames as u64, clip.sample_rate, seconds)?;
    if clip.stream.is_some() && end < f64::from(clip.sample_rate) {
        return Err("Native audio streams require at least one authored second".into());
    }
    Ok(end)
}

fn prepare(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
    paused: bool,
) -> Result<PreparedAudio, String> {
    prepare_at_rate(clips, world, fixed_dt, paused, 48000)
}

fn prepare_at_rate(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
    paused: bool,
    output_rate: u32,
) -> Result<PreparedAudio, String> {
    prepare_with(
        clips,
        world,
        fixed_dt,
        paused,
        output_rate,
        &mut Skips::strict(),
    )
}

fn prepare_with(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
    paused: bool,
    output_rate: u32,
    skips: &mut Skips,
) -> Result<PreparedAudio, String> {
    let has_mixer = world.has_component_type::<AudioMixer>();
    let has_source = world.has_component_type::<AudioSource>();
    let has_foley = world
        .resource::<FoleyQueue>()
        .is_some_and(|queue| !queue.events.is_empty());
    if !has_mixer && !has_source && !has_foley && !world.has_component_type::<AudioListener>() {
        validate_tick_duration(fixed_dt)?;
        return Ok(PreparedAudio {
            voices: Vec::new(),
            procedural_voices: Vec::new(),
            output_rate,
        });
    }
    validate_world_with(clips, world, fixed_dt, skips)?;
    let mix = if has_mixer {
        extract_audio_mix(world)?
    } else {
        None
    };
    let listener = match mix.as_ref().and_then(|frame| frame.listener.clone()) {
        Some(listener) => listener,
        None => listener_frame(world)?,
    };
    let mut voices = Vec::new();
    if let Some(mix) = mix {
        let incarnation = world
            .entity_lifetime(&mix.mixer)
            .ok_or("Native audio mixer owner is missing")?
            .generation;
        let music_group_id = mix
            .voices
            .iter()
            .any(|voice| voice.music_layer.is_some())
            .then(|| format!("{}:{incarnation}:{}", mix.mixer, mix.source_hash));
        for voice in mix.voices {
            if voice
                .dsp
                .reverb
                .as_ref()
                .is_some_and(|reverb| reverb.impulse.is_some())
            {
                return Err(
                    "Native audio projection requires unsupported imported reverb impulse".into(),
                );
            }
            let Some(clip) = skips.clip(clips, &voice.asset)?.cloned() else {
                continue;
            };
            let end = duration_end(&clip, Some(f64::from(voice.duration_ticks) * fixed_dt))?;
            let position = (f64::from(voice.position_ticks)
                + f64::from(voice.position_fraction) / 256.)
                * fixed_dt
                * f64::from(clip.sample_rate);
            let gain = spatial_gains(
                1.,
                voice.spatial.as_ref(),
                voice.position.unwrap_or([0.; 3]),
                &listener,
            );
            let rate = mixer::sanitize_playback_rate(voice.speed_q8.map_or_else(
                || f64::from(voice.pitch_q8) / 256.,
                |speed_q8| f64::from(speed_q8) / 256.,
            ));
            voices.push(VoiceIntent {
                music_group: voice.music_layer.as_ref().and(music_group_id.clone()),
                window_ready: true,
                key: format!(
                    "mixer:{}:{incarnation}:{}:{}",
                    mix.mixer, mix.source_hash, voice.id
                ),
                segments: streaming::segments(clips, &clip)?,
                clip,
                position: if voice.looped {
                    position % end
                } else {
                    position
                },
                end,
                rate,
                looped: voice.looped,
                paused: paused || mix.paused,
                gain,
                spatial: voice.spatial.is_some(),
                input_gain: voice.gain,
                dsp: dsp::PreparedDsp::new_with_room(&voice.dsp, voice.room.as_ref(), output_rate),
            });
        }
    }
    if has_source {
        for (view, source) in world.iter_views_with::<AudioSource>() {
            let id = view.id();
            // A source spawned after features.audio is valid without transport until
            // the producer's next update. Device projection must remain silent, not
            // initialize simulation state or reject a restorable late-tick spawn.
            let Some(state) = view.get::<AudioState>() else {
                continue;
            };
            if !state.playing || !view.is_active() {
                continue;
            }
            let incarnation = view.generation();
            let Some(clip) = skips.clip(clips, &source.asset)?.cloned() else {
                continue;
            };
            let end = duration_end(
                &clip,
                source
                    .duration_ticks
                    .map(|ticks| f64::from(ticks) * fixed_dt),
            )?;
            let position = state.position_ticks as f64 * fixed_dt * f64::from(clip.sample_rate);
            let spatial = source.spatial.then_some(AudioSpatial {
                room_mask: 0,
                physics: None,
                occlusion_mask: 0,
                min_distance: 1.,
                max_distance: 10000.,
                rolloff: AudioRolloff::Inverse,
            });
            voices.push(VoiceIntent {
                music_group: None,
                window_ready: true,
                key: format!(
                    "source:{id}:{incarnation}:{}:{}:{}",
                    source.asset, state.generation, source.looped
                ),
                segments: streaming::segments(clips, &clip)?,
                clip,
                position: if source.looped {
                    position % end
                } else {
                    position
                },
                end,
                rate: 1.,
                looped: source.looped,
                paused,
                gain: spatial_gains(
                    source.gain,
                    spatial.as_ref(),
                    if source.spatial {
                        world.world_transform(id)?.translation
                    } else {
                        [0.; 3]
                    },
                    &listener,
                ),
                spatial: source.spatial,
                input_gain: 1.,
                dsp: dsp::PreparedDsp::default(),
            });
        }
    }
    let mut procedural_voices = Vec::new();
    if has_foley && let Some(foley_mix) = extract_foley_mix(world, &listener)? {
        let world_id = world.world_instance_id();
        for voice in foley_mix.voices {
            if voice
                .dsp
                .reverb
                .as_ref()
                .is_some_and(|reverb| reverb.impulse.is_some())
            {
                return Err(
                    "Native audio projection requires unsupported imported reverb impulse".into(),
                );
            }
            let gain = spatial_gains(
                1.0,
                voice.spatial.as_ref(),
                voice.event.position.unwrap_or([0.0; 3]),
                &listener,
            );
            let start_frame = (f64::from(voice.event.age_ticks) * fixed_dt * f64::from(output_rate))
                .round() as usize;
            procedural_voices.push(procedural_sfx::ProceduralVoiceIntent {
                key: format!("foley:{world_id}:{}", voice.event.id),
                sfx: voice.event.sfx,
                seed: voice.event.seed,
                pitch: voice.event.pitch,
                pitch_variation: voice.event.pitch_variation,
                intensity: voice.event.intensity,
                start_frame,
                paused,
                gain,
                spatial: voice.spatial.is_some(),
                input_gain: voice.effective_gain,
                dsp: dsp::PreparedDsp::new_with_room(&voice.dsp, voice.room.as_ref(), output_rate),
            });
        }
    }
    if voices.len() + procedural_voices.len() > MAX_NATIVE_AUDIO_VOICES {
        return Err("Native audio projection exceeds combined 64-voice device bound".into());
    }
    if voices
        .iter()
        .filter(|voice| voice.clip.stream.is_some())
        .count()
        > MAX_NATIVE_STREAM_VOICES
    {
        return Err("Native audio projection exceeds 16 streamed voices".into());
    }
    for voice in &mut voices {
        streaming::retain_window(voice);
    }
    Ok(PreparedAudio {
        voices,
        procedural_voices,
        output_rate,
    })
}

fn spatial_gains(
    gain: f32,
    spatial: Option<&AudioSpatial>,
    position: [f32; 3],
    listener: &AudioListenerFrame,
) -> [f32; 2] {
    let Some(spatial) = spatial else {
        return [gain; 2];
    };
    let attenuation = audio_spatial_gain(spatial, position, listener.eye);
    let direction = std::array::from_fn::<_, 3, _>(|i| position[i] - listener.eye[i]);
    let [a, b, c] = listener.forward;
    let [d, e, f] = listener.up;
    let right = [b * f - c * e, c * d - a * f, a * e - b * d];
    let length = |value: [f32; 3]| value.into_iter().map(|v| v * v).sum::<f32>().sqrt();
    let denominator = length(direction) * length(right);
    let pan = if denominator > 0.000001 {
        (direction
            .into_iter()
            .zip(right)
            .map(|(a, b)| a * b)
            .sum::<f32>()
            / denominator)
            .clamp(-1., 1.)
    } else {
        0.
    };
    // Explicit equal-power stereo projection, not an HRTF implementation.
    let angle = (pan + 1.) * std::f32::consts::FRAC_PI_4;
    [
        angle.cos() * gain * attenuation,
        angle.sin() * gain * attenuation,
    ]
}

fn listener_frame(world: &EngineWorld) -> Result<AudioListenerFrame, String> {
    if world.has_component_type::<AudioListener>()
        && let Some((id, _)) = world.iter::<AudioListener>().next()
    {
        let matrix = world.world_matrix(id)?;
        let forward = (-matrix.z_axis.truncate()).normalize();
        let right = forward.cross(matrix.y_axis.truncate()).normalize();
        let up = right.cross(forward).normalize();
        if !forward.is_finite() || !up.is_finite() {
            return Err("Native audio listener axes collapse after composition".into());
        }
        return Ok(AudioListenerFrame {
            eye: matrix.w_axis.truncate().to_array(),
            forward: forward.to_array(),
            up: up.to_array(),
        });
    }
    if let Some(camera) = follow_camera_view(world)? {
        let (yaw_sin, yaw_cos) = camera.yaw.sin_cos();
        let (pitch_sin, pitch_cos) = camera.pitch.sin_cos();
        let radial = [yaw_sin * pitch_cos, pitch_sin, yaw_cos * pitch_cos];
        return Ok(AudioListenerFrame {
            eye: std::array::from_fn(|i| camera.target[i] + radial[i] * camera.distance),
            forward: radial.map(|value| -value),
            up: [-yaw_sin * pitch_sin, pitch_cos, -yaw_cos * pitch_sin],
        });
    }
    Ok(AudioListenerFrame {
        eye: [0.; 3],
        forward: [0., 0., -1.],
        up: [0., 1., 0.],
    })
}

#[cfg(feature = "output")]
fn output_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mixer: &Arc<Mutex<Mixer>>,
    counters: &Arc<Counters>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32> + mixer::OutputSample,
{
    let mixer = Arc::clone(mixer);
    let errors = Arc::clone(counters);
    let counters = Arc::clone(counters);
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                counters.callbacks.fetch_add(1, Ordering::Relaxed);
                counters
                    .output_frames
                    .fetch_add((data.len() / channels) as u64, Ordering::Relaxed);
                // The real-time thread must never wait on asset admission/host work.
                let Ok(mut mixer) = mixer.try_lock() else {
                    data.fill(T::from_sample(0.));
                    counters
                        .callback_contentions
                        .fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let nonzero = mixer.render_chunk(data, channels, rate);
                counters
                    .nonzero_samples
                    .fetch_add(nonzero, Ordering::Relaxed);
            },
            move |error| {
                errors.report_device_error(error);
            },
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
