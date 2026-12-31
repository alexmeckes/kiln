//! Device-independent audio admission limits and metadata checks shared with `engine_desktop`.
use engine_features::{AudioDsp, SoundCue};

pub const MAX_NATIVE_AUDIO_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_NATIVE_AUDIO_ASSETS: usize = 1024;

/// Shared authored-duration admission. Inspectors use validated metadata; the
/// device adapter uses its fully decoded clip. Neither changes the game clock.
pub fn audio_duration_end(
    frames: u64,
    sample_rate: u32,
    seconds: Option<f64>,
) -> Result<f64, String> {
    let end = seconds.map_or(frames as f64, |time| time * f64::from(sample_rate));
    if !end.is_finite() || end <= 0. || end > frames as f64 + 0.0001 {
        return Err("Native audio authored duration exceeds decoded clip frames".into());
    }
    Ok(end.min(frames as f64))
}

pub fn audio_cue(name: &str, cue: &SoundCue) -> Result<(), String> {
    audio_cue_for_target(
        name,
        cue,
        cfg!(any(target_os = "android", target_os = "ios")),
    )
}

/// Inspect authored audio for an explicit export target, independent of the host.
pub fn audio_cue_for_target(name: &str, cue: &SoundCue, mobile: bool) -> Result<(), String> {
    cue.dsp.validate()?;
    let unsupported_desktop = cue
        .dsp
        .reverb
        .as_ref()
        .is_some_and(|reverb| reverb.impulse.is_some());
    let unsupported_mobile = mobile
        && (cue.speed.is_some()
            || cue.dsp.reverb.is_some()
            || cue.dsp != AudioDsp::default()
            || cue.spatial.as_ref().is_some_and(|spatial| {
                spatial.room_mask != 0 || spatial.occlusion_mask != 0 || spatial.physics.is_some()
            }));
    if unsupported_desktop || unsupported_mobile {
        return Err(format!(
            "Native audio cue {name:?} requires unsupported imported reverb impulse (mobile also excludes speed, reverb, rooms, DSP and occlusion)"
        ));
    }
    Ok(())
}

/// Offline duration metadata. Streams reserve PCM dynamically for each live
/// logical/device window (including candidate and callback snapshots), under the
/// adapter's 128 MiB cap. A static declaration is not a residency guarantee.
pub fn audio_metadata(
    bytes: &[u8],
    mobile: bool,
) -> Result<engine_assets::audio::AudioInfo, String> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        if mobile {
            return Err("Mobile audio does not yet support segmented stream manifests".into());
        }
        let manifest =
            engine_assets::audio::AudioStream::parse(bytes).map_err(|error| error.message)?;
        return Ok(engine_assets::audio::AudioInfo {
            codec: "stream".into(),
            sample_rate: manifest.sample_rate,
            channels: manifest.channels,
            frames: manifest.frames(),
            decoded_bytes: 0,
            pcm_sample_bytes: 0,
        });
    }
    engine_assets::audio::inspect_audio(bytes).map_err(|error| error.message)
}

pub fn audio_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return Err("Mobile audio does not yet support segmented stream manifests".into());
        }
        engine_assets::audio::AudioStream::parse(bytes).map_err(|error| error.message)?;
    }
    Ok(())
}
