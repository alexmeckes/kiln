//! Explicit rectangular room approximation: six image sources and a Sabine tail.
//! No device samples, hidden ray traces or mutable acoustic cache enter simulation.
use super::{AudioMixFrame, AudioReverb, validation};
use engine_core::{Component, EngineBuilder, EngineWorld, EntityHandle, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const AUDIO_ROOM: &str = "engine.audio_room@1";

const MAX_ROOM_SCRATCH_CAP: usize = 16;

#[derive(Clone, Copy)]
struct RoomEntry {
    handle: EntityHandle,
    room_size: [f32; 3],
    absorption: [f32; 6],
    mask: u16,
    priority: i16,
    wet: f32,
    inverse: Mat4,
    composed_size: Vec3,
}

#[derive(Default)]
struct AudioRoomsScratch {
    rooms: Vec<RoomEntry>,
}

impl AudioRoomsScratch {
    fn reset_and_cap(&mut self) {
        self.rooms.clear();
        if self.rooms.capacity() > MAX_ROOM_SCRATCH_CAP {
            self.rooms.shrink_to_fit();
        }
    }
}

thread_local! {
    static AUDIO_ROOMS_SCRATCH: std::cell::RefCell<AudioRoomsScratch> =
        std::cell::RefCell::new(AudioRoomsScratch::default());
}

fn with_rooms_scratch<R>(f: impl FnOnce(&mut AudioRoomsScratch) -> R) -> R {
    let mut scratch = AUDIO_ROOMS_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = AUDIO_ROOMS_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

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
fn room_wire_eligible(room: &AudioRoom) -> bool {
    room.size.iter().copied().all(validation::f32_wire_safe)
        && room
            .absorption
            .iter()
            .copied()
            .all(validation::f32_wire_safe)
        && validation::f32_wire_safe(room.wet)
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
pub(super) fn scene_check(context: &ValidationContext<'_>) -> Result<(), String> {
    let scene = context.scene();
    let mut count = 0usize;
    for (id, e) in &scene.entities {
        if !e.components.contains_key(AUDIO_ROOM) {
            continue;
        }
        count += 1;
        if count > 16 {
            return Err("At most16 audio rooms".into());
        }
        let matrix = super::environment::source_matrix(context, id)?;
        if let Some(room) = context.runtime_component::<AudioRoom>(id, AUDIO_ROOM) {
            frame(room, matrix)?;
        } else {
            let room: AudioRoom =
                AudioRoom::deserialize(&e.components[AUDIO_ROOM]).map_err(|e| e.to_string())?;
            frame(&room, matrix)?;
        }
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AudioRoom>() {
        return Ok(());
    }
    let mut count = 0usize;
    for (handle, room) in world.iter_handles::<AudioRoom>() {
        count += 1;
        if count > 16 {
            return Err("At most16 audio rooms".into());
        }
        let id = world.entity_id(handle).ok_or("Audio room handle missing")?;
        frame(room, world.world_matrix(id)?)?;
    }
    Ok(())
}
fn inside(p: Vec3, size: Vec3) -> bool {
    p.abs().cmple(size * 0.5).all()
}
pub(super) fn project_single_voice(
    world: &EngineWorld,
    listener: &super::AudioListenerFrame,
    position: [f32; 3],
    spatial: &super::AudioSpatial,
    dsp: &mut super::AudioDsp,
    out_room: &mut Option<AudioRoomFrame>,
) -> Result<(), String> {
    if spatial.room_mask == 0 || !world.has_component_type::<AudioRoom>() {
        return Ok(());
    }
    let eye = Vec3::from_array(listener.eye);
    let pos = Vec3::from_array(position);
    with_rooms_scratch(|scratch| {
        scratch.rooms.clear();
        for (handle, room) in world.iter_handles::<AudioRoom>() {
            if room.enabled && (room.mask & spatial.room_mask) != 0 {
                let id = world.entity_id(handle).ok_or("Audio room handle missing")?;
                let matrix = world.world_matrix(id)?;
                let composed_size = frame(room, matrix)?;
                scratch.rooms.push(RoomEntry {
                    handle,
                    room_size: room.size,
                    absorption: room.absorption,
                    mask: room.mask,
                    priority: room.priority,
                    wet: room.wet,
                    inverse: matrix.inverse(),
                    composed_size,
                });
            }
        }
        scratch.rooms.sort_by_key(|a| std::cmp::Reverse(a.priority));
        for room in &scratch.rooms {
            let source = room.inverse.transform_point3(pos);
            let listener_local = room.inverse.transform_point3(eye);
            if !inside(source, room.room_size.into())
                || !inside(listener_local, room.room_size.into())
            {
                continue;
            }
            let quantize = |v: Vec3| (v * 4.).round() * 0.25;
            let source = quantize(source);
            let listener_local = quantize(listener_local);
            let size = room.composed_size;
            let scale = size.x / room.room_size[0];
            let direct = source.distance(listener_local) * scale;
            let mut reflections = Vec::with_capacity(6);
            let mut area_absorption = 0.;
            for wall in 0..6 {
                let axis = wall / 2;
                let sign = if wall % 2 == 0 { -1. } else { 1. };
                let mut image = source;
                image[axis] = sign * room.room_size[axis] - source[axis];
                let distance = image.distance(listener_local) * scale;
                reflections.push(AudioReflection {
                    delay_seconds: ((distance - direct) / 343.).clamp(0., 1.),
                    gain: libm::sqrtf(1. - room.absorption[wall]) / (6. * distance.max(1.)),
                });
                area_absorption +=
                    size[(axis + 1) % 3] * size[(axis + 2) % 3] * room.absorption[wall];
            }
            dsp.reverb = Some(AudioReverb {
                wet: room.wet,
                decay_seconds: (0.161 * size.x * size.y * size.z / area_absorption).clamp(0.05, 2.),
                pre_delay_seconds: 0.,
                damping: room.absorption.iter().sum::<f32>() / 6.,
                ..Default::default()
            });
            let id = world
                .entity_id(room.handle)
                .ok_or("Audio room handle missing")?;
            *out_room = Some(AudioRoomFrame {
                entity: id.to_owned(),
                reflections,
            });
            break;
        }
        Ok(())
    })
}

pub(super) fn project(world: &EngineWorld, mix: &mut AudioMixFrame) -> Result<(), String> {
    let Some(listener) = &mix.listener else {
        return Ok(());
    };
    let needs_rooms = mix
        .voices
        .iter()
        .any(|v| v.spatial.as_ref().is_some_and(|s| s.room_mask != 0));
    if !needs_rooms {
        return Ok(());
    }
    let eye = Vec3::from_array(listener.eye);
    with_rooms_scratch(|scratch| {
        scratch.rooms.clear();
        if world.has_component_type::<AudioRoom>() {
            // `iter_handles` yields entities in canonical ascending UUID order, so a
            // stable descending sort on `priority` preserves exact UUID tie-breaks.
            for (handle, room) in world.iter_handles::<AudioRoom>() {
                if room.enabled {
                    let id = world.entity_id(handle).ok_or("Audio room handle missing")?;
                    let matrix = world.world_matrix(id)?;
                    let composed_size = frame(room, matrix)?;
                    scratch.rooms.push(RoomEntry {
                        handle,
                        room_size: room.size,
                        absorption: room.absorption,
                        mask: room.mask,
                        priority: room.priority,
                        wet: room.wet,
                        inverse: matrix.inverse(),
                        composed_size,
                    });
                }
            }
        }
        scratch.rooms.sort_by_key(|a| std::cmp::Reverse(a.priority));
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
            for room in &scratch.rooms {
                if room.mask & spatial.room_mask == 0 {
                    continue;
                }
                let source = room.inverse.transform_point3(position);
                let listener = room.inverse.transform_point3(eye);
                if !inside(source, room.room_size.into())
                    || !inside(listener, room.room_size.into())
                {
                    continue;
                }
                // Quantized local observations bound device impulse replacement during motion.
                let quantize = |v: Vec3| (v * 4.).round() * 0.25;
                let source = quantize(source);
                let listener = quantize(listener);
                let size = room.composed_size;
                let scale = size.x / room.room_size[0];
                let direct = source.distance(listener) * scale;
                let mut reflections = Vec::with_capacity(6);
                let mut area_absorption = 0.;
                for wall in 0..6 {
                    let axis = wall / 2;
                    let sign = if wall % 2 == 0 { -1. } else { 1. };
                    let mut image = source;
                    image[axis] = sign * room.room_size[axis] - source[axis];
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
                    decay_seconds: (0.161 * size.x * size.y * size.z / area_absorption)
                        .clamp(0.05, 2.),
                    pre_delay_seconds: 0.,
                    damping: room.absorption.iter().sum::<f32>() / 6.,
                    ..Default::default()
                });
                let id = world
                    .entity_id(room.handle)
                    .ok_or("Audio room handle missing")?;
                voice.room = Some(AudioRoomFrame {
                    entity: id.to_owned(),
                    reflections,
                });
                break;
            }
        }
        Ok(())
    })
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AudioRoom>(AUDIO_ROOM,json!({"requires":[engine_model::TRANSFORM],"description":"Explicit rectangular acoustic room; up to16, positive uniform scale; priority then UUID selects one containing listener and voice. Six first-order reflections plus capped Sabine tail; no mesh inference.","fields":{"size":"full XYZ meters0.5..100","absorption":"six energy fractions0.01..1 in -X,+X,-Y,+Y,-Z,+Z order","mask":"u16 default1","priority":"i16 default0","wet":"0..1 default0.25","enabled":"bool defaulttrue"}}),AudioRoom::validate)?;
    builder.enable_runtime_component_validation::<AudioRoom>(AUDIO_ROOM, room_wire_eligible)?;
    builder.enable_runtime_component_hash::<AudioRoom>(AUDIO_ROOM)?;
    let registry = builder.model_registry_mut();
    registry.register_context_scene_validator(
        "engine.audio_rooms@1",
        |context| match scene_check(context) {
            Ok(()) => vec![],
            Err(e) => vec![Diagnostic::new("audio_rooms", "/entities", e)],
        },
    )?;
    registry.declare_builtin_scene_validator_reads(
        "engine.audio_rooms@1",
        &[],
        &[],
        Some(&[AUDIO_ROOM]),
    )?;
    registry
        .declare_builtin_scene_validator_borrow::<AudioRoom>("engine.audio_rooms@1", AUDIO_ROOM)?;
    registry.declare_builtin_scene_validator_borrow::<Transform>(
        "engine.audio_rooms@1",
        engine_model::TRANSFORM,
    )?;
    registry.declare_builtin_scene_validator_watch(
        "engine.audio_rooms@1",
        &[AUDIO_ROOM],
        &[(&[AUDIO_ROOM], &[engine_model::TRANSFORM])],
        true,
        true,
    )?;
    Ok(())
}
