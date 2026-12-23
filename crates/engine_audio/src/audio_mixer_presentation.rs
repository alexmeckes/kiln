//! Read-only device intent. Projection never advances clocks or writes mixer state.
use super::{
    AudioMixFrame, AudioMixVoice, AudioMixer, AudioMixerState, AudioRolloff, AudioSpatial,
    validate_world,
};
use engine_core::EngineWorld;
use std::collections::BTreeMap;

fn project_mix(
    source: &AudioMixer,
    state: &AudioMixerState,
    id: &str,
    persistent_root: bool,
) -> AudioMixFrame {
    // At most 16 buses are allowed by mixer validation; track soloed buses on the stack.
    let mut solos: [&str; 16] = [""; 16];
    let mut solo_count = 0usize;
    for (key, bus) in &state.buses {
        if bus.solo && solo_count < solos.len() {
            solos[solo_count] = key.as_str();
            solo_count += 1;
        }
    }
    let solo_slice = &solos[..solo_count];
    let mut buses = BTreeMap::new();
    for key in source.buses.keys() {
        let audible = solo_slice.is_empty()
            || solo_slice
                .iter()
                .any(|solo| source.bus_descends_from(key, solo));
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
    let mut voices = Vec::with_capacity(state.voices.len());
    for v in &state.voices {
        let cue = &source.cues[&v.cue];
        let variant = &cue.variants[v.variant as usize];
        voices.push(AudioMixVoice {
            room: None,
            speed_q8: cue.speed.map(|speed| (speed * 256.).round() as u16),
            id: v.id,
            physics_hit: None,
            physics_scope: None,
            pitch_q8: v.pitch_q8,
            position_fraction: v.position_fraction,
            dsp: cue.dsp.clone(),
            occlusion_gain: 1.,
            occluders: vec![],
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
        });
    }
    AudioMixFrame {
        mixer: id.into(),
        listener: None,
        source_hash: state.source_hash.clone(),
        persistent_root,
        clock: state.clock,
        paused: state.paused,
        voices,
        buses,
    }
}
pub fn extract_audio_mix(world: &EngineWorld) -> Result<Option<AudioMixFrame>, String> {
    validate_world(world)?;
    let Some((handle, source)) = world.iter_handles::<AudioMixer>().next() else {
        return Ok(None);
    };
    let id = world.entity_id(handle).unwrap();
    let state = world.get_by_handle::<AudioMixerState>(handle).unwrap();
    let mut frame = project_mix(
        source,
        state,
        id,
        world.has_component_named(id, "engine.persistent_entity@1"),
    );
    if world.has_activation_overrides() && !world.is_entity_active(id) {
        frame.paused = true;
    }
    super::environment::project(world, &mut frame)?;
    super::rooms::project(world, &mut frame)?;
    Ok(Some(frame))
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
