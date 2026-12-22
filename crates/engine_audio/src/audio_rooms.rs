//! Explicit rectangular room approximation: six image sources and a Sabine tail.
//! No device samples, hidden ray traces or mutable acoustic cache enter simulation.
use super::{AudioMixFrame, AudioReverb};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const AUDIO_ROOM: &str = "engine.audio_room@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioRoom {
    pub size: [f32; 3],
    /// -X,+X,-Y,+Y,-Z,+Z energy absorption fractions.
    pub absorption: [f32; 6],
    pub mask: u16,
    pub priority: i16,
    pub wet: f32,
    pub enabled: bool,
}
impl Default for AudioRoom {
    fn default() -> Self {
        Self {
            size: [10., 3., 10.],
            absorption: [0.3; 6],
            mask: 1,
            priority: 0,
            wet: 0.25,
            enabled: true,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioReflection {
    pub delay_seconds: f32,
    pub gain: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioRoomFrame {
    pub entity: String,
    pub reflections: Vec<AudioReflection>,
}
impl AudioRoom {
    fn validate(&self) -> Result<(), String> {
        if !self
            .size
            .iter()
            .all(|v| v.is_finite() && (0.5..=100.).contains(v))
            || !self
                .absorption
                .iter()
                .all(|v| v.is_finite() && (0.01..=1.).contains(v))
            || !self.wet.is_finite()
            || !(0. ..=1.).contains(&self.wet)
        {
            return Err("Audio room needs size0.5..100m, absorption0.01..1 and wet0..1".into());
        }
        Ok(())
    }
}
fn frame(room: &AudioRoom, m: Mat4) -> Result<Vec3, String> {
    room.validate()?;
    let axes = [
        m.x_axis.truncate(),
        m.y_axis.truncate(),
        m.z_axis.truncate(),
    ];
    let lengths = Vec3::new(axes[0].length(), axes[1].length(), axes[2].length());
    if !m.is_finite()
        || m.determinant() <= 0.
        || lengths.min_element() <= 0.0001
        || m.w_axis.truncate().abs().max_element() > 100000.
        || (lengths.max_element() - lengths.min_element()) > lengths.max_element() * 0.0001
        || [(0, 1), (0, 2), (1, 2)]
            .iter()
            .any(|&(a, b)| axes[a].dot(axes[b]).abs() > lengths[a] * lengths[b] * 0.0001)
    {
        return Err("Audio room needs positive uniform composed scale, orthogonal axes and bounded position".into());
    }
    let size = Vec3::from_array(room.size) * lengths;
    if size.min_element() < 0.5 || size.max_element() > 100. {
        return Err("Composed room size must stay0.5..100m".into());
    }
    Ok(size)
}
pub(super) fn scene_check(scene: &Scene) -> Result<(), String> {
    let rooms: Vec<_> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(AUDIO_ROOM))
        .collect();
    if rooms.len() > 16 {
        return Err("At most16 audio rooms".into());
    }
    for (id, e) in rooms {
        let room: AudioRoom =
            AudioRoom::deserialize(&e.components[AUDIO_ROOM]).map_err(|e| e.to_string())?;
        frame(&room, super::environment::source_matrix(scene, id)?)?;
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AudioRoom>() {
        return Ok(());
    }
    let mut count = 0usize;
    for (id, room) in world.iter::<AudioRoom>() {
        count += 1;
        if count > 16 {
            return Err("At most16 audio rooms".into());
        }
        frame(room, world.world_matrix(id)?)?;
    }
    Ok(())
}
fn inside(p: Vec3, size: Vec3) -> bool {
    p.abs().cmple(size * 0.5).all()
}
pub(super) fn project(world: &EngineWorld, mix: &mut AudioMixFrame) -> Result<(), String> {
    let Some(listener) = &mix.listener else {
        return Ok(());
    };
    let eye = Vec3::from_array(listener.eye);
    let mut rooms = Vec::new();
    if world.has_component_type::<AudioRoom>() {
        for (id, room) in world.iter::<AudioRoom>() {
            if room.enabled {
                let matrix = world.world_matrix(id)?;
                rooms.push((id.to_owned(), room, matrix, frame(room, matrix)?));
            }
        }
    }
    rooms.sort_by(|a, b| b.1.priority.cmp(&a.1.priority).then(a.0.cmp(&b.0)));
    for voice in &mut mix.voices {
        let Some(spatial) = &voice.spatial else {
            continue;
        };
        if spatial.room_mask == 0 {
            continue;
        }
        // Keep a stable convolution topology outside rooms; wet0 is explicit bypass.
        voice.dsp.reverb = Some(AudioReverb {
            wet: 0.,
            pre_delay_seconds: 0.,
            ..Default::default()
        });
        let position =
            Vec3::from_array(voice.position.ok_or("Room voice requires birth position")?);
        for (id, room, matrix, size) in &rooms {
            if room.mask & spatial.room_mask == 0 {
                continue;
            }
            let inverse = matrix.inverse();
            let source = inverse.transform_point3(position);
            let listener = inverse.transform_point3(eye);
            if !inside(source, room.size.into()) || !inside(listener, room.size.into()) {
                continue;
            }
            // Quantized local observations bound device impulse replacement during motion.
            let quantize = |v: Vec3| (v * 4.).round() * 0.25;
            let source = quantize(source);
            let listener = quantize(listener);
            let scale = size.x / room.size[0];
            let direct = source.distance(listener) * scale;
            let mut reflections = Vec::with_capacity(6);
            let mut area_absorption = 0.;
            for wall in 0..6 {
                let axis = wall / 2;
                let sign = if wall % 2 == 0 { -1. } else { 1. };
                let mut image = source;
                image[axis] = sign * room.size[axis] - source[axis];
                let distance = image.distance(listener) * scale;
                reflections.push(AudioReflection {
                    delay_seconds: ((distance - direct) / 343.).clamp(0., 1.),
                    gain: libm::sqrtf(1. - room.absorption[wall]) / (6. * distance.max(1.)),
                });
                area_absorption +=
                    size[(axis + 1) % 3] * size[(axis + 2) % 3] * room.absorption[wall];
            }
            voice.dsp.reverb = Some(AudioReverb {
                wet: room.wet,
                decay_seconds: (0.161 * size.x * size.y * size.z / area_absorption).clamp(0.05, 2.),
                pre_delay_seconds: 0.,
                damping: room.absorption.iter().sum::<f32>() / 6.,
                ..Default::default()
            });
            voice.room = Some(AudioRoomFrame {
                entity: id.clone(),
                reflections,
            });
            break;
        }
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AudioRoom>(AUDIO_ROOM,json!({"requires":[engine_model::TRANSFORM],"description":"Explicit rectangular acoustic room; up to16, positive uniform scale; priority then UUID selects one containing listener and voice. Six first-order reflections plus capped Sabine tail; no mesh inference.","fields":{"size":"full XYZ meters0.5..100","absorption":"six energy fractions0.01..1 in -X,+X,-Y,+Y,-Z,+Z order","mask":"u16 default1","priority":"i16 default0","wet":"0..1 default0.25","enabled":"bool defaulttrue"}}),AudioRoom::validate)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.audio_rooms@1", |scene| match scene_check(scene) {
            Ok(()) => vec![],
            Err(e) => vec![Diagnostic::new("audio_rooms", "/entities", e)],
        })?;
    Ok(())
}
