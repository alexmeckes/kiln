//! Bounded read-only acoustics and portable device effects. No device feedback,
//! collision inference or mutable DSP memory participates in gameplay.
use super::{AUDIO_MIXER, AudioMixFrame, AudioMixer, validation};
use engine_core::{Component, EngineBuilder, EngineWorld, EntityHandle, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const AUDIO_LISTENER: &str = "engine.audio_listener@1";
pub const AUDIO_OCCLUDER: &str = "engine.audio_occluder@1";

const MAX_OCCLUDER_SCRATCH_CAP: usize = 64;

#[derive(Clone, Copy)]
struct OccluderEntry {
    handle: EntityHandle,
    size: [f32; 3],
    mask: u16,
    gain: f32,
    low_pass_hz: f32,
    inverse: Mat4,
}

#[derive(Default)]
struct AudioEnvScratch {
    boxes: Vec<OccluderEntry>,
}

impl AudioEnvScratch {
    fn reset_and_cap(&mut self) {
        self.boxes.clear();
        if self.boxes.capacity() > MAX_OCCLUDER_SCRATCH_CAP {
            self.boxes.shrink_to_fit();
        }
    }
}

thread_local! {
    static AUDIO_ENV_SCRATCH: std::cell::RefCell<AudioEnvScratch> =
        std::cell::RefCell::new(AudioEnvScratch::default());
}

fn with_env_scratch<R>(f: impl FnOnce(&mut AudioEnvScratch) -> R) -> R {
    let mut scratch = AUDIO_ENV_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = AUDIO_ENV_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AudioListener {}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioListenerFrame {
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioOccluder {
    pub size: [f32; 3],
    pub mask: u16,
    pub gain: f32,
    pub low_pass_hz: f32,
    pub enabled: bool,
}
impl Default for AudioOccluder {
    fn default() -> Self {
        Self {
            size: [1.; 3],
            mask: 1,
            gain: 0.4,
            low_pass_hz: 1200.,
            enabled: true,
        }
    }
}
impl AudioOccluder {
    fn validate(&self) -> Result<(), String> {
        if !self
            .size
            .iter()
            .all(|v| v.is_finite() && (0.001..=10000.).contains(v))
            || !self.gain.is_finite()
            || !(0. ..=1.).contains(&self.gain)
            || !frequency(self.low_pass_hz)
        {
            return Err("Audio box needs size0.001..10000, gain0..1 and cutoff20..20000Hz".into());
        }
        Ok(())
    }
}
fn occluder_wire_eligible(occluder: &AudioOccluder) -> bool {
    occluder.size.iter().copied().all(validation::f32_wire_safe)
        && validation::f32_wire_safe(occluder.gain)
        && validation::f32_wire_safe(occluder.low_pass_hz)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioCompressor {
    pub threshold_db: f32,
    pub knee_db: f32,
    pub ratio: f32,
    pub attack: f32,
    pub release: f32,
}
impl Default for AudioCompressor {
    fn default() -> Self {
        Self {
            threshold_db: -24.,
            knee_db: 30.,
            ratio: 12.,
            attack: 0.003,
            release: 0.25,
        }
    }
}
/// Finite generated stereo impulse. DSP history is device state, never gameplay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioReverb {
    /// Immutable short audio asset; None uses the generated impulse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impulse: Option<String>,
    pub wet: f32,
    pub decay_seconds: f32,
    pub pre_delay_seconds: f32,
    pub damping: f32,
    pub seed: u32,
}
impl Default for AudioReverb {
    fn default() -> Self {
        Self {
            impulse: None,
            wet: 0.25,
            decay_seconds: 0.8,
            pre_delay_seconds: 0.02,
            damping: 0.5,
            seed: 0,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioDsp {
    pub low_pass_hz: Option<f32>,
    pub high_pass_hz: Option<f32>,
    pub compressor: Option<AudioCompressor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverb: Option<AudioReverb>,
}
fn frequency(v: f32) -> bool {
    v.is_finite() && (20. ..=20000.).contains(&v)
}
impl AudioDsp {
    pub fn validate(&self) -> Result<(), String> {
        if self.low_pass_hz.is_some_and(|v| !frequency(v))
            || self.high_pass_hz.is_some_and(|v| !frequency(v))
            || self
                .low_pass_hz
                .zip(self.high_pass_hz)
                .is_some_and(|(low, high)| high >= low)
        {
            return Err("DSP frequencies need20..20000Hz and high-pass below low-pass".into());
        }
        if let Some(r) = &self.reverb {
            if let Some(id) = &r.impulse {
                if id.len() != 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err("Reverb impulse requires an immutable SHA256 audio asset".into());
                }
                if r.decay_seconds != 0.8 || r.damping != 0.5 || r.seed != 0 {
                    return Err("Imported impulses require default generated decay/damping/seed; only wet and predelay apply".into());
                }
            }

            for (value, min, max) in [
                (r.wet, 0., 1.),
                (r.decay_seconds, 0.05, 2.),
                (r.pre_delay_seconds, 0., 0.1),
                (r.damping, 0., 1.),
            ] {
                if !value.is_finite() || !(min..=max).contains(&value) {
                    return Err(
                        "Reverb requires wet/damping0..1, decay0.05..2s and predelay0..0.1s".into(),
                    );
                }
            }
        }
        if let Some(c) = &self.compressor {
            for (value, min, max) in [
                (c.threshold_db, -100., 0.),
                (c.knee_db, 0., 40.),
                (c.ratio, 1., 20.),
                (c.attack, 0., 1.),
                (c.release, 0., 1.),
            ] {
                if !value.is_finite() || !(min..=max).contains(&value) {
                    return Err("DSP compressor parameters exceed portable WebAudio bounds".into());
                }
            }
        }
        Ok(())
    }
}
fn validate_matrix(matrix: Mat4) -> Result<(), String> {
    if !matrix.is_finite()
        || matrix.to_cols_array().iter().any(|v| v.abs() > 1e6)
        || matrix.determinant().abs() < 1e-8
        || !matrix.inverse().is_finite()
    {
        return Err("Audio spatial frame must be finite, nonsingular and within +/-1000000".into());
    }
    Ok(())
}
fn listener_frame(matrix: Mat4) -> Result<AudioListenerFrame, String> {
    validate_matrix(matrix)?;
    let eye = matrix.transform_point3(Vec3::ZERO);
    let forward = matrix.transform_vector3(Vec3::NEG_Z).normalize();
    let right = forward.cross(matrix.transform_vector3(Vec3::Y)).normalize();
    let up = right.cross(forward).normalize();
    if !forward.is_finite() || !up.is_finite() {
        return Err("Audio listener axes collapse after composition".into());
    }
    Ok(AudioListenerFrame {
        eye: eye.to_array(),
        forward: forward.to_array(),
        up: up.to_array(),
    })
}
fn validate_box(source: &AudioOccluder, matrix: Mat4) -> Result<(), String> {
    source.validate()?;
    validate_matrix(matrix)?;
    for x in [-0.5, 0.5] {
        for y in [-0.5, 0.5] {
            for z in [-0.5, 0.5] {
                let point =
                    matrix.transform_point3(Vec3::new(x, y, z) * Vec3::from_array(source.size));
                if !point.is_finite() || point.abs().max_element() > 1e6 {
                    return Err("Composed audio box exceeds +/-1000000".into());
                }
            }
        }
    }
    Ok(())
}
pub(super) fn source_matrix(context: &ValidationContext<'_>, id: &str) -> Result<Mat4, String> {
    let scene = context.scene();
    let mut chain = [Mat4::IDENTITY; 256];
    let mut chain_len = 0usize;
    let mut seen: [&str; 256] = [""; 256];
    let mut current = Some(id);
    while let Some(cur_id) = current {
        if chain_len >= 256 || seen[..chain_len].contains(&cur_id) {
            return Err("Audio hierarchy cyclic or too deep".into());
        }
        let entity = scene.entities.get(cur_id).ok_or("Missing audio ancestor")?;
        let local = if let Some(live) =
            context.runtime_component::<Transform>(cur_id, engine_model::TRANSFORM)
        {
            Mat4::from_scale_rotation_translation(
                live.scale.into(),
                Quat::from_array(live.rotation),
                live.translation.into(),
            )
        } else {
            let t: Transform = entity
                .components
                .get(engine_model::TRANSFORM)
                .map(serde::Deserialize::deserialize)
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            Mat4::from_scale_rotation_translation(
                t.scale.into(),
                Quat::from_array(t.rotation),
                t.translation.into(),
            )
        };
        seen[chain_len] = cur_id;
        chain[chain_len] = local;
        chain_len += 1;
        current = entity.parent.as_deref();
    }
    let mut result = Mat4::IDENTITY;
    for &m in chain[..chain_len].iter().rev() {
        result *= m;
    }
    validate_matrix(result)?;
    Ok(result)
}
fn needs_listener(source: &AudioMixer) -> bool {
    source.cues.values().any(|c| {
        c.spatial
            .as_ref()
            .is_some_and(|s| s.occlusion_mask != 0 || s.room_mask != 0 || s.physics.is_some())
    })
}
fn scene_check(context: &ValidationContext<'_>) -> Result<(), String> {
    let scene = context.scene();
    let listeners = scene
        .entities
        .values()
        .filter(|e| e.components.contains_key(AUDIO_LISTENER))
        .count();
    let occluders = scene
        .entities
        .values()
        .filter(|e| e.components.contains_key(AUDIO_OCCLUDER))
        .count();
    if listeners > 1 || occluders > 64 {
        return Err("Audio supports one explicit listener and64 authored occlusion boxes".into());
    }
    for (id, e) in &scene.entities {
        if e.components.contains_key(AUDIO_LISTENER) {
            listener_frame(source_matrix(context, id)?)?;
        }
        if e.components.contains_key(AUDIO_OCCLUDER) {
            let matrix = source_matrix(context, id)?;
            if let Some(source) = context.runtime_component::<AudioOccluder>(id, AUDIO_OCCLUDER) {
                validate_box(source, matrix)?;
            } else if let Some(raw) = e.components.get(AUDIO_OCCLUDER) {
                let source: AudioOccluder =
                    AudioOccluder::deserialize(raw).map_err(|e| e.to_string())?;
                validate_box(&source, matrix)?;
            }
        }
        if listeners != 1 && e.components.contains_key(AUDIO_MIXER) {
            if let Some(mixer) = context.runtime_component::<AudioMixer>(id, AUDIO_MIXER) {
                if needs_listener(mixer) {
                    return Err("Occlusion-enabled cues require one explicit audio listener".into());
                }
            } else if let Ok(Some(mixer)) = context.decode::<AudioMixer>(id, AUDIO_MIXER)
                && needs_listener(&mixer)
            {
                return Err("Occlusion-enabled cues require one explicit audio listener".into());
            }
        }
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    super::rooms::validate_world(world)?;
    let has_listener = world.has_component_type::<AudioListener>();
    let has_occluder = world.has_component_type::<AudioOccluder>();
    let has_mixer = world.has_component_type::<AudioMixer>();
    if !has_listener && !has_occluder && !has_mixer {
        return Ok(());
    }
    let mut listener_count = 0usize;
    if has_listener {
        for (handle, _) in world.iter_handles::<AudioListener>() {
            listener_count += 1;
            if listener_count > 1 {
                return Err("Audio listener/occluder capacity exceeded".into());
            }
            let id = world
                .entity_id(handle)
                .ok_or("Audio listener handle missing")?;
            listener_frame(world.world_matrix(id)?)?;
        }
    }
    if has_occluder {
        let mut occluder_count = 0usize;
        for (handle, occluder) in world.iter_handles::<AudioOccluder>() {
            occluder_count += 1;
            if occluder_count > 64 {
                return Err("Audio listener/occluder capacity exceeded".into());
            }
            let id = world
                .entity_id(handle)
                .ok_or("Audio occluder handle missing")?;
            validate_box(occluder, world.world_matrix(id)?)?;
        }
    }
    if has_mixer {
        for (_, mixer) in world.iter_handles::<AudioMixer>() {
            if listener_count != 1 && needs_listener(mixer) {
                return Err("Occlusion requires one explicit listener".into());
            }
            for config in mixer
                .cues
                .values()
                .filter_map(|c| c.spatial.as_ref()?.physics.as_ref())
            {
                let available = match config.dimension {
                    super::AudioPhysicsDimension::Xy => {
                        world.extension::<super::AudioPhysics2dQuery>().is_some()
                    }
                    super::AudioPhysicsDimension::Xyz => {
                        world.extension::<super::AudioPhysics3dQuery>().is_some()
                    }
                };
                if !available {
                    return Err(
                        "Physics audio occlusion requires the matching dimensional physics plugin"
                            .into(),
                    );
                }
            }
        }
    }
    Ok(())
}
/// Positive-volume intersection of the open source-listener segment with an
/// affine box. Tangencies and coincident source/listener positions do not absorb.
fn intersects(inverse: Mat4, size: Vec3, a: Vec3, b: Vec3) -> bool {
    if a.distance_squared(b) < 1e-12 {
        return false;
    }
    let start = inverse.transform_point3(a);
    let delta = inverse.transform_point3(b) - start;
    let half = size * 0.5;
    let mut near = 0.000001f32;
    let mut far = 0.999999f32;
    for axis in 0..3 {
        if delta[axis].abs() < 1e-12 {
            if start[axis].abs() >= half[axis] {
                return false;
            }
        } else {
            let t0 = (-half[axis] - start[axis]) / delta[axis];
            let t1 = (half[axis] - start[axis]) / delta[axis];
            near = near.max(t0.min(t1));
            far = far.min(t0.max(t1));
        }
    }
    far > near
}
pub(super) fn project_single_voice(
    world: &EngineWorld,
    listener: &AudioListenerFrame,
    position: [f32; 3],
    spatial: &super::AudioSpatial,
    gain: &mut f32,
    dsp: &mut AudioDsp,
) -> Result<(), String> {
    if spatial.occlusion_mask == 0 && spatial.physics.is_none() {
        return Ok(());
    }
    let eye = Vec3::from_array(listener.eye);
    let point = Vec3::from_array(position);
    let mut occlusion_gain = 1.0_f32;
    let mut cutoff = dsp.low_pass_hz.unwrap_or(20_000.0);
    if spatial.occlusion_mask != 0 && world.has_component_type::<AudioOccluder>() {
        for (handle, source) in world.iter_handles::<AudioOccluder>() {
            if !source.enabled || (source.mask & spatial.occlusion_mask) == 0 {
                continue;
            }
            let id = world
                .entity_id(handle)
                .ok_or("Audio occluder handle missing")?;
            let inverse = world.world_matrix(id)?.inverse();
            if intersects(inverse, source.size.into(), eye, point) {
                occlusion_gain *= source.gain;
                cutoff = cutoff.min(source.low_pass_hz);
            }
        }
    }
    if let Some(config) = &spatial.physics
        && world.has_component_type::<AudioListener>()
        && let Some((listener_handle, _)) = world.iter_handles::<AudioListener>().next()
        && let Some(listener_id) = world.entity_id(listener_handle)
    {
        let (hit, _) = super::physics::query(world, listener_id, listener.eye, position, config)?;
        if hit.is_some() {
            occlusion_gain *= config.gain;
            cutoff = cutoff.min(config.low_pass_hz);
        }
    }
    *gain *= occlusion_gain;
    dsp.low_pass_hz = Some(cutoff);
    Ok(())
}

pub(super) fn project(world: &EngineWorld, frame: &mut AudioMixFrame) -> Result<(), String> {
    if !world.has_component_type::<AudioListener>() {
        return Ok(());
    }
    let Some((listener_handle, _)) = world.iter_handles::<AudioListener>().next() else {
        return Ok(());
    };
    let listener_id = world
        .entity_id(listener_handle)
        .ok_or("Audio listener handle missing")?;
    let listener = listener_frame(world.world_matrix(listener_id)?)?;
    let eye = Vec3::from_array(listener.eye);
    frame.listener = Some(listener);
    let needs_boxes = world.has_component_type::<AudioOccluder>()
        && frame
            .voices
            .iter()
            .any(|v| v.spatial.as_ref().is_some_and(|s| s.occlusion_mask != 0));
    with_env_scratch(|scratch| {
        scratch.boxes.clear();
        if needs_boxes {
            for (handle, source) in world.iter_handles::<AudioOccluder>() {
                if source.enabled {
                    let id = world
                        .entity_id(handle)
                        .ok_or("Audio occluder handle missing")?;
                    scratch.boxes.push(OccluderEntry {
                        handle,
                        size: source.size,
                        mask: source.mask,
                        gain: source.gain,
                        low_pass_hz: source.low_pass_hz,
                        inverse: world.world_matrix(id)?.inverse(),
                    });
                }
            }
        }
        for voice in &mut frame.voices {
            let Some(spatial) = &voice.spatial else {
                continue;
            };
            if spatial.occlusion_mask == 0 && spatial.physics.is_none() {
                continue;
            }
            // A bypass cutoff keeps the device graph stable while geometry enters/leaves.
            let mut cutoff = voice.dsp.low_pass_hz.unwrap_or(20000.);
            let point = Vec3::from_array(
                voice
                    .position
                    .ok_or("Spatial voice has no birth position")?,
            );
            for entry in &scratch.boxes {
                if entry.mask & spatial.occlusion_mask != 0
                    && intersects(entry.inverse, entry.size.into(), eye, point)
                {
                    voice.occlusion_gain *= entry.gain;
                    cutoff = cutoff.min(entry.low_pass_hz);
                    if let Some(id) = world.entity_id(entry.handle) {
                        voice.occluders.push(id.to_owned());
                    }
                }
            }
            if let Some(config) = &spatial.physics {
                let (hit, scope) = super::physics::query(
                    world,
                    listener_id,
                    eye.to_array(),
                    point.to_array(),
                    config,
                )?;
                if hit.is_some() {
                    voice.occlusion_gain *= config.gain;
                    cutoff = cutoff.min(config.low_pass_hz);
                }
                voice.physics_hit = hit;
                voice.physics_scope = Some(scope);
            }
            voice.gain *= voice.occlusion_gain;
            voice.dsp.low_pass_hz = Some(cutoff);
        }
        Ok(())
    })
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AudioListener>(AUDIO_LISTENER,json!({"requires":[engine_model::TRANSFORM],"description":"One explicit listener; composed -Z forward/+Y up. Overrides camera listener. Required for occlusion-enabled cues.","fields":{}}),|_|Ok(()))?;
    builder.enable_runtime_component_validation::<AudioListener>(AUDIO_LISTENER, |_| true)?;
    builder.enable_runtime_component_hash::<AudioListener>(AUDIO_LISTENER)?;
    builder.register_component::<AudioOccluder>(AUDIO_OCCLUDER,json!({"requires":[engine_model::TRANSFORM],"description":"Explicit acoustic affine box, not inferred from physics or meshes. Up to64 boxes; open segment intersection multiplies loss gain and takes minimum cutoff. Read-only projection.","fields":{"size":"three full lengths0.001..10000 default[1,1,1]","mask":"u16 default1","gain":"0..1 default0.4","low_pass_hz":"20..20000 default1200","enabled":"bool defaulttrue"}}),AudioOccluder::validate)?;
    builder.enable_runtime_component_validation::<AudioOccluder>(
        AUDIO_OCCLUDER,
        occluder_wire_eligible,
    )?;
    builder.enable_runtime_component_hash::<AudioOccluder>(AUDIO_OCCLUDER)?;
    let registry = builder.model_registry_mut();
    registry.register_context_scene_validator("engine.audio_environment@1", |context| {
        match scene_check(context) {
            Ok(()) => vec![],
            Err(e) => vec![Diagnostic::new("audio_environment", "/entities", e)],
        }
    })?;
    registry.declare_builtin_scene_validator_reads(
        "engine.audio_environment@1",
        &[],
        &[],
        Some(&[AUDIO_LISTENER, AUDIO_OCCLUDER, AUDIO_MIXER]),
    )?;
    registry.declare_builtin_scene_validator_borrow::<AudioListener>(
        "engine.audio_environment@1",
        AUDIO_LISTENER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<AudioOccluder>(
        "engine.audio_environment@1",
        AUDIO_OCCLUDER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<AudioMixer>(
        "engine.audio_environment@1",
        AUDIO_MIXER,
    )?;
    registry.declare_builtin_scene_validator_borrow::<Transform>(
        "engine.audio_environment@1",
        engine_model::TRANSFORM,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.audio_environment@1",
        &[AUDIO_LISTENER, AUDIO_OCCLUDER, AUDIO_MIXER],
        &[(
            &[AUDIO_LISTENER, AUDIO_OCCLUDER],
            &[engine_model::TRANSFORM],
        )],
        true,
        true,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn affine_boxes_preserve_segment_geometry_and_exclude_tangency() {
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 3., 1.),
            Quat::from_rotation_z(0.7),
            Vec3::new(4., 5., 0.),
        );
        let p = |v| m.transform_point3(v);
        assert!(intersects(
            m.inverse(),
            Vec3::ONE,
            p(Vec3::new(-2., 0., 0.)),
            p(Vec3::new(2., 0., 0.))
        ));
        assert!(!intersects(
            Mat4::IDENTITY,
            Vec3::ONE,
            Vec3::new(-2., 0.5, 0.),
            Vec3::new(2., 0.5, 0.)
        ));
        assert!(!intersects(
            m.inverse(),
            Vec3::ONE,
            p(Vec3::new(-2., 2., 0.)),
            p(Vec3::new(2., 2., 0.))
        ));
        assert!(!intersects(
            m.inverse(),
            Vec3::ONE,
            p(Vec3::ZERO),
            p(Vec3::ZERO)
        ));
        assert!(intersects(
            m.inverse(),
            Vec3::ONE,
            p(Vec3::ZERO),
            p(Vec3::new(2., 0., 0.))
        ));
        assert!(
            validate_box(
                &AudioOccluder::default(),
                Mat4::from_translation(Vec3::new(1e6, 0., 0.))
            )
            .is_err()
        );
    }
}
