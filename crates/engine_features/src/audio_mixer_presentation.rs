//! Read-only device intent. Projection never advances clocks or writes mixer state.
use super::{
    AudioMixFrame, AudioMixVoice, AudioMixer, AudioMixerState, AudioRolloff, AudioSpatial,
    validate_world,
};
use engine_core::EngineWorld;
use std::collections::{BTreeMap, BTreeSet};

fn project_mix(source: &AudioMixer, state: &AudioMixerState, id: &str) -> AudioMixFrame {
    let solos: BTreeSet<_> = state
        .buses
        .iter()
        .filter(|(_, b)| b.solo)
        .map(|(key, _)| key.as_str())
        .collect();
    let mut buses = BTreeMap::new();
    for key in source.buses.keys() {
        let audible =
            solos.is_empty() || solos.iter().any(|solo| source.bus_descends_from(key, solo));
        let mut value = if audible { 1. } else { 0. };
        let mut cursor = Some(key.as_str());
        // Preserve child-to-root multiplication and authored duck-rule order;
        // re-associating these floating-point products changes the device intent.
        while let Some(bus) = cursor {
            let b = &state.buses[bus];
            value *= if b.mute { 0. } else { b.gain.value() };
            for (index, rule) in source.ducks.iter().enumerate() {
                if rule.target_bus == bus {
                    value *= state.ducks[index].value();
                }
            }
            cursor = source.buses[bus].parent.as_deref();
        }
        buses.insert(key.clone(), value);
    }
    let voices = state
        .voices
        .iter()
        .map(|v| {
            let cue = &source.cues[&v.cue];
            let variant = &cue.variants[v.variant as usize];
            AudioMixVoice {
                id: v.id,
                cue: v.cue.clone(),
                asset: variant.asset.clone(),
                bus: cue.bus.clone(),
                position_ticks: v.position_ticks,
                duration_ticks: variant.duration_ticks,
                looped: cue.looped,
                gain: (variant.gain
                    * v.random_gain
                    * v.play_gain
                    * state.voice_layer_gain(v)
                    * buses[&cue.bus])
                    .clamp(0., 4.),
                position: v.position,
                spatial: cue.spatial.clone(),
                music_layer: v.music_layer.clone(),
            }
        })
        .collect();
    AudioMixFrame {
        mixer: id.into(),
        clock: state.clock,
        paused: state.paused,
        voices,
        buses,
    }
}
pub fn extract_audio_mix(world: &EngineWorld) -> Result<Option<AudioMixFrame>, String> {
    validate_world(world)?;
    let ids = world.query::<AudioMixer>();
    Ok(ids.first().map(|id| {
        project_mix(
            world.get::<AudioMixer>(id).unwrap(),
            world.get::<AudioMixerState>(id).unwrap(),
            id,
        )
    }))
}
/// Spatial attenuation is explicit and bounded. Device hosts apply this same
/// distance contract; attenuation is zero at/after max, unity at/before min.
pub fn audio_spatial_gain(spatial: &AudioSpatial, source: [f32; 3], listener: [f32; 3]) -> f32 {
    let distance = (glam::Vec3::from_array(source) - glam::Vec3::from_array(listener)).length();
    if distance >= spatial.max_distance {
        0.
    } else if distance <= spatial.min_distance {
        1.
    } else {
        match spatial.rolloff {
            AudioRolloff::Linear => {
                1. - (distance - spatial.min_distance)
                    / (spatial.max_distance - spatial.min_distance)
            }
            AudioRolloff::Inverse => spatial.min_distance / distance,
        }
    }
}
