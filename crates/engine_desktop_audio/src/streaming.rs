//! Host-side bounded stream windows. The device only sees immutable PCM snapshots;
//! ledger ownership and worker settlement remain the host resource service's job.
use super::*;
use std::collections::BTreeSet;

pub(super) fn segments(
    clips: &BTreeMap<String, Arc<Clip>>,
    clip: &Clip,
) -> Result<Vec<mixer::SegmentPcm>, String> {
    let Some(stream) = &clip.stream else {
        return Ok(Vec::new());
    };
    let mut start = 0;
    let mut result = Vec::new();
    for segment in &stream.segments {
        if let Some(pcm) = clips.get(&segment.asset) {
            if pcm.stream.is_some()
                || pcm.frames as u64 != segment.frames
                || pcm.channels != clip.channels
                || pcm.sample_rate != clip.sample_rate
            {
                return Err("Native stream segment differs from admitted manifest".into());
            }
            result.push(mixer::SegmentPcm {
                id: segment.asset.clone(),
                start,
                clip: pcm.clone(),
            });
        }
        start += segment.frames as usize;
    }
    Ok(result)
}

pub(super) fn window(intent: &VoiceIntent, position: f64, ids: &mut BTreeSet<String>) {
    let Some(stream) = &intent.clip.stream else {
        return;
    };
    // Reserve two seconds of device-time lookahead, plus the maximum phase drift
    // accepted by the mixer. Include both interpolation endpoints and an early
    // loop wrap; authored loop ends may be inside any segment, including the first.
    let rate = mixer::sanitize_playback_rate(intent.rate);
    let frames = f64::from(stream.sample_rate) * (2. * rate + 0.2);
    let end = intent.end;
    let position = if intent.looped {
        position.rem_euclid(end)
    } else {
        position.min(end)
    };
    let mut add_range = |low: f64, high: f64| {
        let mut start = 0_u64;
        for segment in &stream.segments {
            let stop = start + segment.frames;
            if (stop as f64) > low && (start as f64) <= high.min(end.ceil() - 1.) {
                ids.insert(segment.asset.clone());
            }
            start = stop;
        }
    };
    add_range(
        (position - f64::from(stream.sample_rate) * 0.1).max(0.),
        (position + frames + 1.).min(end),
    );
    if intent.looped && position < f64::from(stream.sample_rate) * 0.1 {
        add_range(
            (end - (f64::from(stream.sample_rate) * 0.1 - position)).max(0.),
            end,
        );
    }
    if intent.looped && position + frames + 1. >= end {
        add_range(0., (position + frames + 1. - end).min(end));
    }
}

pub(super) fn retain_window(intent: &mut VoiceIntent) {
    let mut ids = BTreeSet::new();
    window(intent, intent.position, &mut ids);
    intent.segments.retain(|segment| ids.contains(&segment.id));
    intent.window_ready = ids.iter().all(|id| {
        intent
            .segments
            .iter()
            .any(|segment| &segment.id == id && !segment.clip.samples.is_empty())
    });
}

fn required(
    clips: &BTreeMap<String, Arc<Clip>>,
    world: &EngineWorld,
    fixed_dt: f64,
    skips: &mut Skips,
) -> Result<BTreeSet<String>, String> {
    let has_source = world.has_component_type::<AudioSource>();
    let has_mixer = world.has_component_type::<AudioMixer>();
    if !has_source && !has_mixer {
        return Ok(BTreeSet::new());
    }
    let frame = prepare_with(clips, world, fixed_dt, false, 48000, skips)?;
    let mut ids = BTreeSet::new();
    if has_source {
        for (_, source) in world.iter::<AudioSource>() {
            ids.insert(source.asset.clone());
        }
    }
    if has_mixer {
        for (_, mixer) in world.iter::<AudioMixer>() {
            for cue in mixer.cues.values() {
                ids.extend(cue.variants.iter().map(|variant| variant.asset.clone()));
            }
        }
    }
    for voice in frame.voices {
        window(&voice, voice.position, &mut ids);
    }
    Ok(ids)
}

impl NativeAudioAssets {
    pub fn required_assets(
        &self,
        world: &EngineWorld,
        fixed_dt: f64,
    ) -> Result<BTreeSet<String>, String> {
        required(&self.clips, world, fixed_dt, &mut Skips::strict())
    }
    /// F5: like `required_assets`, but a voice whose clip has no metadata (it degraded at
    /// construction) is skipped. The ids it names stay in the result for the caller to drop.
    pub fn required_assets_lenient(
        &self,
        world: &EngineWorld,
        fixed_dt: f64,
    ) -> Result<BTreeSet<String>, String> {
        required(&self.clips, world, fixed_dt, &mut Skips::lenient())
    }
    /// Startup verifies every dependency, including dormant segments; later
    /// workers must still recheck immutable packaged hashes before publication.
    pub fn validate_stream_segment(
        &self,
        id: &str,
        index: usize,
        bytes: &[u8],
    ) -> Result<(), String> {
        let stream = self
            .clips
            .get(id)
            .and_then(|clip| clip.stream.as_ref())
            .ok_or("Unknown native audio stream")?;
        let segment = stream
            .segments
            .get(index)
            .ok_or("Stream segment index out of bounds")?;
        if format!("{:x}", Sha256::digest(bytes)) != segment.asset {
            return Err("Native stream segment SHA256 mismatch".into());
        }
        stream
            .validate_segment(index, bytes)
            .map_err(|error| error.message)?;
        Ok(())
    }
}

impl NativeAudio {
    pub fn callback_assets(&self) -> Result<BTreeSet<String>, String> {
        // Logical windows come from the complete metadata catalog in Resources.
        // This supplemental owner protects every callback-held PCM allocation,
        // including retired voices until their next publication/reset.
        if !self.mixer_has_voices {
            return Ok(BTreeSet::new());
        }
        let mut ids = BTreeSet::new();
        let mixer = self
            .mixer
            .lock()
            .map_err(|_| "Native audio callback state is poisoned")?;
        for (voice, position) in mixer.positions() {
            ids.extend(voice.segments.iter().map(|segment| segment.id.clone()));
            window(voice, position, &mut ids);
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::Pcm;
    use engine_assets::audio::{AudioSegment, AudioStream};

    fn fixture() -> (Arc<Clip>, BTreeMap<String, Arc<Clip>>) {
        let stream = AudioStream {
            format: "engine-audio-stream".into(),
            version: 1,
            sample_rate: 8000,
            channels: 1,
            segments: vec![
                AudioSegment {
                    asset: "a".repeat(64),
                    frames: 8000,
                },
                AudioSegment {
                    asset: "b".repeat(64),
                    frames: 8000,
                },
                AudioSegment {
                    asset: "c".repeat(64),
                    frames: 8000,
                },
            ],
        };
        let clip = Arc::new(Clip {
            samples: Pcm::F32(vec![]),
            stream: Some(stream.clone()),
            sample_rate: 8000,
            channels: 1,
            frames: 24000,
            reserved_bytes: 1024,
        });
        let mut clips = BTreeMap::new();
        for (index, segment) in stream.segments.iter().enumerate() {
            clips.insert(
                segment.asset.clone(),
                Arc::new(Clip {
                    samples: Pcm::F32(vec![index as f32; 8000]),
                    stream: None,
                    sample_rate: 8000,
                    channels: 1,
                    frames: 8000,
                    reserved_bytes: 32000,
                }),
            );
        }
        (clip, clips)
    }
    fn voice(clip: Arc<Clip>, clips: &BTreeMap<String, Arc<Clip>>, position: f64) -> VoiceIntent {
        VoiceIntent {
            input_gain: 1.,
            dsp: super::dsp::PreparedDsp::default(),
            key: "stream".into(),
            music_group: None,
            window_ready: true,
            segments: segments(clips, &clip).unwrap(),
            clip,
            position,
            end: 24000.,
            rate: 1.,
            looped: true,
            paused: false,
            gain: [1.; 2],
            spatial: false,
        }
    }

    #[test]
    fn metadata_accepts_whitespace_manifests_without_decoding_dormant_pcm() {
        let (clip, _) = fixture();
        let bytes = format!(
            " \n{}",
            serde_json::to_string(clip.stream.as_ref().unwrap()).unwrap()
        )
        .into_bytes();
        let id = format!("{:x}", Sha256::digest(&bytes));
        let mut assets = NativeAudioAssets::default();
        assets.insert_metadata_asset(&id, &bytes).unwrap();
        assert!(assets.clips[&id].samples.is_empty());
        assert_eq!(assets.clips[&id].frames, 24000);
        let prepared = PreparedClip::decode(&id, &bytes).unwrap();
        assert!(prepared.clip.stream.is_some());
        let mut corrupt = bytes;
        corrupt.push(b'!');
        assert!(assets.insert_metadata_asset(&id, &corrupt).is_err());
    }

    #[test]
    fn fractional_segment_and_authored_loop_end_share_exact_interpolation() {
        let (clip, clips) = fixture();
        let mut mixer = Mixer::default();
        mixer.apply(PreparedAudio::from_voices(vec![voice(
            clip.clone(),
            &clips,
            7999.5,
        )]));
        assert_eq!(mixer.next_frame(16000), [0.5; 2]);
        assert_eq!(mixer.next_frame(16000), [1.; 2]);
        assert_eq!(mixer.segment_crossings, 1);
        let mut intent = voice(clip, &clips, 8001.25);
        intent.end = 8001.5;
        mixer.clear();
        mixer.apply(PreparedAudio::from_voices(vec![intent]));
        assert_eq!(mixer.next_frame(16000), [0.75; 2]);
        assert_eq!(mixer.next_frame(16000), [0.; 2]);
    }

    #[test]
    fn loop_window_prefetches_start_and_respects_short_authored_duration() {
        let (clip, clips) = fixture();
        let mut intent = voice(clip, &clips, 15999.5);
        intent.end = 16000.;
        let mut ids = BTreeSet::new();
        window(&intent, intent.position, &mut ids);
        assert!(ids.contains(&"a".repeat(64)));
        assert!(ids.contains(&"b".repeat(64)));
        // Frame exactly at end belongs to the loop start, not the next segment.
        assert!(!ids.contains(&"c".repeat(64)));
    }

    #[test]
    fn initial_window_readiness_requires_real_pcm_for_every_requested_segment() {
        let (clip, mut clips) = fixture();
        clips.remove(&"b".repeat(64));
        let mut missing = voice(clip.clone(), &clips, 0.);
        retain_window(&mut missing);
        assert!(!missing.window_ready);
        let (_, complete) = fixture();
        let mut ready = voice(clip.clone(), &complete, 0.);
        retain_window(&mut ready);
        assert!(ready.window_ready);
        let mut metadata = BTreeMap::new();
        for (id, pcm) in &complete {
            metadata.insert(
                id.clone(),
                Arc::new(Clip {
                    samples: Pcm::F32(vec![]),
                    stream: None,
                    sample_rate: pcm.sample_rate,
                    channels: pcm.channels,
                    frames: pcm.frames,
                    reserved_bytes: 0,
                }),
            );
        }
        let mut empty = voice(clip, &metadata, 0.);
        retain_window(&mut empty);
        assert!(!empty.window_ready);
    }

    #[test]
    fn wrapped_backward_phase_drift_keeps_loop_tail_resident() {
        let (clip, clips) = fixture();
        let intent = voice(clip, &clips, 1.);
        let mut ids = BTreeSet::new();
        window(&intent, intent.position, &mut ids);
        assert!(ids.contains(&"c".repeat(64)));
    }

    #[test]
    fn underrun_is_silent_and_pause_resume_restore_preserve_logical_authority() {
        let (clip, mut clips) = fixture();
        clips.remove(&"b".repeat(64));
        let mut mixer = Mixer::default();
        mixer.apply(PreparedAudio::from_voices(vec![voice(
            clip.clone(),
            &clips,
            7999.5,
        )]));
        assert_eq!(mixer.next_frame(16000), [0.; 2]);
        assert_eq!(mixer.underrun_frames, 1);
        let (_, all) = fixture();
        let mut paused = voice(clip.clone(), &all, 8000.);
        paused.paused = true;
        mixer.apply(PreparedAudio::from_voices(vec![paused]));
        assert_eq!(mixer.next_frame(16000), [0.; 2]);
        mixer.apply(PreparedAudio::from_voices(vec![voice(
            clip.clone(),
            &all,
            8100.,
        )]));
        assert_eq!(mixer.positions().next().unwrap().1, 8100.);
        assert_eq!(mixer.next_frame(16000), [1.; 2]);
        mixer.clear(); // Device graph reset at successful save-load publication.
        mixer.apply(PreparedAudio::from_voices(vec![voice(clip, &all, 7999.5)]));
        assert_eq!(mixer.next_frame(16000), [0.5; 2]);
    }
}
