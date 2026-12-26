use engine_core::{Component, EngineWorld, Material, Shape, TickContext, Transform};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

fn enabled() -> bool {
    true
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnimationClip {
    pub duration_ticks: u32,
    #[serde(default)]
    pub looped: bool,
    #[serde(default = "enabled")]
    pub autoplay: bool,
    pub tracks: Vec<AnimationTrack>,
    #[serde(default)]
    pub markers: Vec<AnimationMarker>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnimationTrack {
    pub property: AnimationProperty,
    pub keys: Vec<Keyframe>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AnimationProperty {
    Translation,
    Rotation,
    Scale,
    Color,
    Roughness,
    Metallic,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    pub tick: u32,
    pub value: Vec<f32>,
}

/// Contiguous Structure-of-Arrays (SoA) compiled keyframe track.
///
/// Stores ticks and 4-lane padded float payloads in two flat `Vec`s with zero
/// per-keyframe heap allocations, eliminating pointer chasing during sampling while
/// producing bit-identical results to scalar [`Keyframe`] sampling.
#[derive(Clone, Debug, PartialEq)]
pub struct SoaTrack {
    pub property: AnimationProperty,
    pub width: u8,
    pub ticks: Vec<u32>,
    pub values: Vec<[f32; 4]>,
}

impl SoaTrack {
    /// Expected component count for `property`.
    #[inline]
    pub const fn property_width(property: AnimationProperty) -> u8 {
        match property {
            AnimationProperty::Translation
            | AnimationProperty::Scale
            | AnimationProperty::Color => 3,
            AnimationProperty::Rotation => 4,
            AnimationProperty::Roughness | AnimationProperty::Metallic => 1,
        }
    }

    /// Compile a slice of authored [`Keyframe`]s into a contiguous [`SoaTrack`].
    pub fn from_keyframes(property: AnimationProperty, keys: &[Keyframe]) -> Result<Self, String> {
        let width = Self::property_width(property);
        let width_usize = usize::from(width);
        let mut ticks = Vec::with_capacity(keys.len());
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            if key.value.len() != width_usize {
                return Err("Keyframe dimensions must match its property and be finite".into());
            }
            let mut packed = [0.0f32; 4];
            packed[..width_usize].copy_from_slice(&key.value);
            ticks.push(key.tick);
            values.push(packed);
        }
        Ok(Self {
            property,
            width,
            ticks,
            values,
        })
    }

    /// Construct a [`SoaTrack`] directly from already-packed contiguous tick and value arrays.
    #[inline]
    pub fn from_raw(property: AnimationProperty, ticks: Vec<u32>, values: Vec<[f32; 4]>) -> Self {
        debug_assert_eq!(ticks.len(), values.len());
        Self {
            property,
            width: Self::property_width(property),
            ticks,
            values,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.ticks.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ticks.is_empty()
    }

    /// Sample this track at `tick`, returning a 4-lane value (valid lanes `0..self.width`)
    /// bit-identical to [`sample_keyframes`].
    #[inline]
    pub fn sample_value(&self, tick: u32) -> [f32; 4] {
        let len = self.ticks.len();
        debug_assert!(len > 0 && len == self.values.len());
        let end = self.ticks.partition_point(|&t| t <= tick);
        if end == len {
            return self.values[len - 1];
        }
        if end == 0 {
            return self.values[0];
        }
        let t0 = self.ticks[end - 1];
        let t1 = self.ticks[end];
        let a = self.values[end - 1];
        let b = self.values[end];
        let factor = (tick - t0) as f32 / (t1 - t0) as f32;
        if self.property == AnimationProperty::Rotation {
            let qa = Quat::from_array(a);
            let mut qb = Quat::from_array(b);
            if qa.dot(qb) < 0. {
                qb = -qb;
            }
            // Normalized linear interpolation avoids platform trigonometric differences.
            (qa + (qb - qa) * factor).normalize().to_array()
        } else {
            let mut out = [0.0f32; 4];
            let w = usize::from(self.width);
            for i in 0..w {
                out[i] = a[i] + (b[i] - a[i]) * factor;
            }
            out
        }
    }

    /// Sample this track into a `Vec<f32>` of length `self.width`, bit-identical to `sample_keyframes`.
    #[inline]
    pub fn sample_vec(&self, tick: u32) -> Vec<f32> {
        let v = self.sample_value(tick);
        v[..usize::from(self.width)].to_vec()
    }

    /// Sample a transform track directly into `pose`, bit-identical to `sample_keyframes_into_transform`.
    #[inline]
    pub fn sample_into_transform(&self, tick: u32, pose: &mut Transform) -> Result<(), String> {
        let len = self.ticks.len();
        if len == 0 {
            return Err("Animation track has no keyframes".into());
        }
        let end = self.ticks.partition_point(|&t| t <= tick);
        if end == len {
            let value = self.values[len - 1];
            match self.property {
                AnimationProperty::Translation => {
                    pose.translation = [value[0], value[1], value[2]];
                }
                AnimationProperty::Rotation => pose.rotation = value,
                AnimationProperty::Scale => pose.scale = [value[0], value[1], value[2]],
                _ => return Err("Rig clips only animate transforms".into()),
            }
            return Ok(());
        }
        if end == 0 {
            let value = self.values[0];
            match self.property {
                AnimationProperty::Translation => {
                    pose.translation = [value[0], value[1], value[2]];
                }
                AnimationProperty::Rotation => pose.rotation = value,
                AnimationProperty::Scale => pose.scale = [value[0], value[1], value[2]],
                _ => return Err("Rig clips only animate transforms".into()),
            }
            return Ok(());
        }
        let t0 = self.ticks[end - 1];
        let t1 = self.ticks[end];
        let a = self.values[end - 1];
        let b = self.values[end];
        let factor = (tick - t0) as f32 / (t1 - t0) as f32;
        match self.property {
            AnimationProperty::Translation => {
                pose.translation = [
                    a[0] + (b[0] - a[0]) * factor,
                    a[1] + (b[1] - a[1]) * factor,
                    a[2] + (b[2] - a[2]) * factor,
                ];
            }
            AnimationProperty::Rotation => {
                let qa = Quat::from_array(a);
                let mut qb = Quat::from_array(b);
                if qa.dot(qb) < 0. {
                    qb = -qb;
                }
                pose.rotation = (qa + (qb - qa) * factor).normalize().to_array();
            }
            AnimationProperty::Scale => {
                pose.scale = [
                    a[0] + (b[0] - a[0]) * factor,
                    a[1] + (b[1] - a[1]) * factor,
                    a[2] + (b[2] - a[2]) * factor,
                ];
            }
            _ => return Err("Rig clips only animate transforms".into()),
        }
        Ok(())
    }

    /// Sample a transform track directly into flat SoA pose channel slices (`T`, `R`, `S`).
    #[inline]
    pub(crate) fn sample_into_soa(
        &self,
        tick: u32,
        joint_idx: usize,
        translations: &mut [Vec3],
        rotations: &mut [Quat],
        scales: &mut [Vec3],
    ) -> Result<(), String> {
        let len = self.ticks.len();
        if len == 0 {
            return Err("Animation track has no keyframes".into());
        }
        let end = self.ticks.partition_point(|&t| t <= tick);
        if end == len {
            let value = self.values[len - 1];
            match self.property {
                AnimationProperty::Translation => {
                    translations[joint_idx] = Vec3::new(value[0], value[1], value[2]);
                }
                AnimationProperty::Rotation => {
                    rotations[joint_idx] = Quat::from_array(value);
                }
                AnimationProperty::Scale => {
                    scales[joint_idx] = Vec3::new(value[0], value[1], value[2]);
                }
                _ => return Err("Rig clips only animate transforms".into()),
            }
            return Ok(());
        }
        if end == 0 {
            let value = self.values[0];
            match self.property {
                AnimationProperty::Translation => {
                    translations[joint_idx] = Vec3::new(value[0], value[1], value[2]);
                }
                AnimationProperty::Rotation => {
                    rotations[joint_idx] = Quat::from_array(value);
                }
                AnimationProperty::Scale => {
                    scales[joint_idx] = Vec3::new(value[0], value[1], value[2]);
                }
                _ => return Err("Rig clips only animate transforms".into()),
            }
            return Ok(());
        }
        let t0 = self.ticks[end - 1];
        let t1 = self.ticks[end];
        let a = self.values[end - 1];
        let b = self.values[end];
        let factor = (tick - t0) as f32 / (t1 - t0) as f32;
        match self.property {
            AnimationProperty::Translation => {
                translations[joint_idx] = Vec3::new(
                    a[0] + (b[0] - a[0]) * factor,
                    a[1] + (b[1] - a[1]) * factor,
                    a[2] + (b[2] - a[2]) * factor,
                );
            }
            AnimationProperty::Rotation => {
                let qa = Quat::from_array(a);
                let mut qb = Quat::from_array(b);
                if qa.dot(qb) < 0. {
                    qb = -qb;
                }
                rotations[joint_idx] = (qa + (qb - qa) * factor).normalize();
            }
            AnimationProperty::Scale => {
                scales[joint_idx] = Vec3::new(
                    a[0] + (b[0] - a[0]) * factor,
                    a[1] + (b[1] - a[1]) * factor,
                    a[2] + (b[2] - a[2]) * factor,
                );
            }
            _ => return Err("Rig clips only animate transforms".into()),
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnimationMarker {
    pub name: String,
    pub tick: u32,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AnimationState {
    pub playing: bool,
    pub position_ticks: u32,
    pub cycles: u64,
}

pub fn validate_animation(clip: &AnimationClip) -> Result<(), String> {
    if clip.duration_ticks == 0
        || clip.duration_ticks > 216000
        || clip.tracks.is_empty()
        || clip.tracks.len() > 16
        || clip.markers.len() > 128
        || clip.tracks.iter().map(|t| t.keys.len()).sum::<usize>() > 4096
    {
        return Err(
            "Animation requires duration1..216000,1..16 tracks,<=4096 total keys and<=128 markers"
                .into(),
        );
    }
    let mut properties = std::collections::BTreeSet::new();
    for track in &clip.tracks {
        if !properties.insert(track.property) || track.keys.is_empty() || track.keys[0].tick != 0 {
            return Err("Tracks must be unique and begin with a key at tick0".into());
        }
        validate_track_keys(track.property, &track.keys, clip.duration_ticks)?;
    }
    validate_markers(&clip.markers, clip.duration_ticks)
}
/// Borrowed validation also serves hierarchy rigs without cloning source keys.
pub(crate) fn validate_track_keys(
    property: AnimationProperty,
    keys: &[Keyframe],
    duration: u32,
) -> Result<(), String> {
    if duration == 0
        || duration > 216000
        || keys.is_empty()
        || keys.len() > 16_384
        || keys[0].tick != 0
    {
        return Err(
            "Animation tracks require duration 1..=216000 and 1..=16384 keys beginning at tick 0"
                .into(),
        );
    }
    let (length, bounds) = match property {
        AnimationProperty::Translation => (3, -100_000.0..=100_000.0),
        AnimationProperty::Scale => (3, 0.001..=1000.0),
        AnimationProperty::Rotation => (4, -1.0..=1.0),
        AnimationProperty::Roughness | AnimationProperty::Metallic => (1, 0.0..=1.0),
        AnimationProperty::Color => (3, 0.0..=1.0),
    };
    let mut previous = None;
    for key in keys {
        if key.tick > duration || previous.is_some_and(|p| key.tick <= p) {
            return Err("Key ticks must be strictly increasing within clip duration".into());
        }
        previous = Some(key.tick);
        // Finite bounds also reject NaN and infinities. Only rescan invalid
        // keys to preserve diagnostic priority across mixed failures.
        if key.value.len() != length || !key.value.iter().all(|v| bounds.contains(v)) {
            if key.value.len() != length || key.value.iter().any(|v| !v.is_finite()) {
                return Err("Keyframe dimensions must match its property and be finite".into());
            }
            return Err("Animation value exceeds property bounds".into());
        }
        if property == AnimationProperty::Rotation
            && (key.value.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001
        {
            return Err("Rotation keys must be normalized XYZW quaternions".into());
        }
    }
    Ok(())
}
#[test]
fn invalid_key_preserves_diagnostic_priority() {
    let check =
        |value| validate_track_keys(AnimationProperty::Color, &[Keyframe { tick: 0, value }], 1);
    assert!(check(vec![0., 0.5, 1.]).is_ok());
    assert_eq!(
        check(vec![2., 0., 0.]).unwrap_err(),
        "Animation value exceeds property bounds"
    );
    for values in [
        vec![2., 0., f32::NAN],
        vec![2., f32::INFINITY, 0.],
        vec![2.],
    ] {
        assert_eq!(
            check(values).unwrap_err(),
            "Keyframe dimensions must match its property and be finite"
        );
    }
}

pub(crate) fn validate_markers(markers: &[AnimationMarker], duration: u32) -> Result<(), String> {
    if markers.is_empty() {
        return Ok(());
    }
    if markers.len() > 512 {
        return Err("Animation exceeds 512 markers".into());
    }
    let mut unique = std::collections::BTreeSet::new();
    for marker in markers {
        if marker.tick > duration
            || marker.name.is_empty()
            || marker.name.len() > 96
            || marker.name.chars().any(char::is_control)
            || !unique.insert((marker.tick, &marker.name))
        {
            return Err("Markers require unique bounded names/ticks within the clip".into());
        }
    }
    Ok(())
}
pub fn validate_animation_state(state: &AnimationState) -> Result<(), String> {
    if state.position_ticks > 216000 || state.cycles > engine_core::MAX_TICK {
        return Err("Animation state exceeds timer bounds".into());
    }
    Ok(())
}
pub(crate) fn sample(track: &AnimationTrack, tick: u32) -> Vec<f32> {
    sample_keyframes(track.property, &track.keys, tick)
}
#[inline]
pub(crate) fn sample_keyframes_into_transform(
    property: AnimationProperty,
    keys: &[Keyframe],
    tick: u32,
    pose: &mut Transform,
) -> Result<(), String> {
    let end = keys.partition_point(|k| k.tick <= tick);
    if end == keys.len() {
        let value = &keys.last().unwrap().value;
        match property {
            AnimationProperty::Translation => pose.translation = [value[0], value[1], value[2]],
            AnimationProperty::Rotation => {
                pose.rotation = [value[0], value[1], value[2], value[3]];
            }
            AnimationProperty::Scale => pose.scale = [value[0], value[1], value[2]],
            _ => return Err("Rig clips only animate transforms".into()),
        }
        return Ok(());
    }
    if end == 0 {
        let value = &keys[0].value;
        match property {
            AnimationProperty::Translation => pose.translation = [value[0], value[1], value[2]],
            AnimationProperty::Rotation => {
                pose.rotation = [value[0], value[1], value[2], value[3]];
            }
            AnimationProperty::Scale => pose.scale = [value[0], value[1], value[2]],
            _ => return Err("Rig clips only animate transforms".into()),
        }
        return Ok(());
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    let factor = (tick - a.tick) as f32 / (b.tick - a.tick) as f32;
    match property {
        AnimationProperty::Translation => {
            pose.translation = [
                a.value[0] + (b.value[0] - a.value[0]) * factor,
                a.value[1] + (b.value[1] - a.value[1]) * factor,
                a.value[2] + (b.value[2] - a.value[2]) * factor,
            ];
        }
        AnimationProperty::Rotation => {
            let qa = Quat::from_array([a.value[0], a.value[1], a.value[2], a.value[3]]);
            let mut qb = Quat::from_array([b.value[0], b.value[1], b.value[2], b.value[3]]);
            if qa.dot(qb) < 0. {
                qb = -qb;
            }
            // Normalized linear interpolation avoids platform trigonometric differences.
            pose.rotation = (qa + (qb - qa) * factor).normalize().to_array();
        }
        AnimationProperty::Scale => {
            pose.scale = [
                a.value[0] + (b.value[0] - a.value[0]) * factor,
                a.value[1] + (b.value[1] - a.value[1]) * factor,
                a.value[2] + (b.value[2] - a.value[2]) * factor,
            ];
        }
        _ => return Err("Rig clips only animate transforms".into()),
    }
    Ok(())
}

pub(crate) fn sample_keyframes(
    property: AnimationProperty,
    keys: &[Keyframe],
    tick: u32,
) -> Vec<f32> {
    let end = keys.partition_point(|k| k.tick <= tick);
    if end == keys.len() {
        return keys.last().unwrap().value.clone();
    }
    if end == 0 {
        return keys[0].value.clone();
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    let factor = (tick - a.tick) as f32 / (b.tick - a.tick) as f32;
    if property == AnimationProperty::Rotation {
        let qa = Quat::from_array(a.value.as_slice().try_into().unwrap());
        let mut qb = Quat::from_array(b.value.as_slice().try_into().unwrap());
        if qa.dot(qb) < 0. {
            qb = -qb;
        }
        // Normalized linear interpolation avoids platform trigonometric differences.
        (qa + (qb - qa) * factor).normalize().to_array().to_vec()
    } else {
        a.value
            .iter()
            .zip(&b.value)
            .map(|(a, b)| a + (b - a) * factor)
            .collect()
    }
}
// Missing state is a newly attached clip, including a spawn after this tick's
// animation system. Initialization is idempotent and never rewinds existing clips.
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<bool, String> {
    let autoplay = world
        .get::<AnimationClip>(id)
        .ok_or("Entity has no animation")?
        .autoplay;
    if world.get::<AnimationState>(id).is_some() {
        return Ok(false);
    }
    world.insert(
        id,
        AnimationState {
            playing: autoplay,
            ..Default::default()
        },
    )?;
    Ok(true)
}
pub fn sample_animation(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let clip = world
        .get::<AnimationClip>(id)
        .ok_or("Entity has no animation")?;
    let position = world
        .get::<AnimationState>(id)
        .ok_or("Entity has no animation playback state")?
        .position_ticks;
    if position > clip.duration_ticks {
        return Err("Animation position exceeds clip duration".into());
    }
    // Finish borrowing the source before writing targets. Only the sampled
    // values cross this boundary, regardless of the authored keyframe count.
    let samples: Vec<_> = clip
        .tracks
        .iter()
        .map(|track| (track.property, sample(track, position)))
        .collect();
    for (property, value) in samples {
        match property {
            AnimationProperty::Translation => {
                world
                    .get_mut::<Transform>(id)
                    .ok_or("Translation animation requires transform")?
                    .translation = value.try_into().unwrap()
            }
            AnimationProperty::Rotation => {
                world
                    .get_mut::<Transform>(id)
                    .ok_or("Rotation animation requires transform")?
                    .rotation = value.try_into().unwrap()
            }
            AnimationProperty::Scale => {
                world
                    .get_mut::<Transform>(id)
                    .ok_or("Scale animation requires transform")?
                    .scale = value.try_into().unwrap()
            }
            AnimationProperty::Color => {
                let color = value.try_into().unwrap();
                if let Some(material) = world.get_mut::<Material>(id) {
                    material.color = color;
                } else {
                    world
                        .get_mut::<Shape>(id)
                        .ok_or("Color animation requires material or shape")?
                        .color = color;
                }
            }
            AnimationProperty::Roughness => {
                world
                    .get_mut::<Material>(id)
                    .ok_or("Roughness animation requires material")?
                    .roughness = value[0]
            }
            AnimationProperty::Metallic => {
                world
                    .get_mut::<Material>(id)
                    .ok_or("Metallic animation requires material")?
                    .metallic = value[0]
            }
        }
    }
    Ok(())
}
pub fn play_animation(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let duration = world
        .get::<AnimationClip>(id)
        .ok_or("Entity has no animation")?
        .duration_ticks;
    let mut state = world
        .get::<AnimationState>(id)
        .ok_or("Missing playback state")?
        .clone();
    if state.position_ticks == duration {
        state.position_ticks = 0;
    }
    state.playing = true;
    world.insert(id, state)?;
    sample_animation(world, id)
}
pub fn pause_animation(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if ensure_state(world, id)? {
        sample_animation(world, id)?;
    }
    world
        .get_mut::<AnimationState>(id)
        .ok_or("Missing playback state")?
        .playing = false;
    Ok(())
}
pub fn seek_animation(world: &mut EngineWorld, id: &str, tick: u32) -> Result<(), String> {
    let duration = world
        .get::<AnimationClip>(id)
        .ok_or("Entity has no animation")?
        .duration_ticks;
    if tick > duration {
        return Err("Seek exceeds animation duration".into());
    }
    ensure_state(world, id)?;
    world
        .get_mut::<AnimationState>(id)
        .ok_or("Missing playback state")?
        .position_ticks = tick;
    sample_animation(world, id)
}
/// Fresh startup and closed fragment admission initialize only missing clocks.
/// Retained sampled output is authoritative until an explicit sample or tick.
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AnimationClip>() {
        return Ok(());
    }
    for id in world.query::<AnimationClip>() {
        if world.get::<AnimationState>(&id).is_none() {
            sample_animation(world, &id)?;
        }
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AnimationClip>() {
        return Ok(());
    }
    for id in world.query::<AnimationClip>() {
        if ensure_state(world, &id)? {
            sample_animation(world, &id)?;
        }
        {
            let state = world
                .get::<AnimationState>(&id)
                .ok_or("Missing animation playback state")?;
            if !state.playing || !world.is_entity_active(&id) {
                continue;
            }
        }
        let mut state = world.get::<AnimationState>(&id).unwrap().clone();
        let clip = world.get::<AnimationClip>(&id).unwrap();
        let duration = clip.duration_ticks;
        let old = state.position_ticks;
        let next = old + 1;
        let wrapped = clip.looped && next >= duration;
        if wrapped {
            state.position_ticks = next % duration;
            state.cycles = state
                .cycles
                .checked_add(1)
                .ok_or("Animation cycle counter overflow")?;
        } else {
            state.position_ticks = next.min(duration);
            if next >= duration {
                state.playing = false;
            }
        }
        let position = state.position_ticks;
        let crossed_markers: Vec<_> = if clip.markers.is_empty() {
            Vec::new()
        } else {
            clip.markers
                .iter()
                .filter(|marker| {
                    (marker.tick > old && marker.tick <= next.min(duration))
                        || (wrapped && marker.tick <= position)
                })
                .map(|marker| marker.name.clone())
                .collect()
        };
        if state.position_ticks <= 216000 && state.cycles <= engine_core::MAX_TICK {
            if let Some(current) = world.get_mut::<AnimationState>(&id) {
                *current = state;
            } else {
                world.insert(&id, state)?;
            }
        } else {
            world.insert(&id, state)?;
        }
        sample_animation(world, &id)?;
        for name in crossed_markers {
            world.emit("animation.marker", &id, None, &name);
        }
        if wrapped {
            world.emit("animation.looped", &id, None, "Animation loop completed");
        } else if next >= duration {
            world.emit(
                "animation.finished",
                &id,
                None,
                "Animation reached its final keyframe",
            );
        }
    }
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AnimationClip>() {
        return Ok(());
    }
    let mut state_updates: Vec<(engine_core::EntityHandle, AnimationState)> = Vec::new();
    let mut transform_updates: Vec<(engine_core::EntityHandle, Transform)> = Vec::new();
    let mut material_updates: Vec<(engine_core::EntityHandle, Material)> = Vec::new();
    let mut shape_updates: Vec<(engine_core::EntityHandle, Shape)> = Vec::new();

    fn sample_into(
        world: &engine_core::ReadWorld<'_>,
        handle: engine_core::EntityHandle,
        clip: &AnimationClip,
        position: u32,
        local_transform: &mut Option<Transform>,
        local_material: &mut Option<Material>,
        local_shape: &mut Option<Shape>,
    ) -> Result<(), String> {
        if position > clip.duration_ticks {
            return Err("Animation position exceeds clip duration".into());
        }
        for track in &clip.tracks {
            let value = sample(track, position);
            match track.property {
                AnimationProperty::Translation => {
                    let t = match local_transform {
                        Some(t) => t,
                        None => local_transform.insert(
                            world
                                .get_by_handle::<Transform>(handle)?
                                .ok_or("Translation animation requires transform")?
                                .clone(),
                        ),
                    };
                    t.translation = value.try_into().unwrap();
                }
                AnimationProperty::Rotation => {
                    let t = match local_transform {
                        Some(t) => t,
                        None => local_transform.insert(
                            world
                                .get_by_handle::<Transform>(handle)?
                                .ok_or("Rotation animation requires transform")?
                                .clone(),
                        ),
                    };
                    t.rotation = value.try_into().unwrap();
                }
                AnimationProperty::Scale => {
                    let t = match local_transform {
                        Some(t) => t,
                        None => local_transform.insert(
                            world
                                .get_by_handle::<Transform>(handle)?
                                .ok_or("Scale animation requires transform")?
                                .clone(),
                        ),
                    };
                    t.scale = value.try_into().unwrap();
                }
                AnimationProperty::Color => {
                    let color: [f32; 3] = value.try_into().unwrap();
                    if let Some(m) = local_material {
                        m.color = color;
                    } else if let Some(material) = world.get_by_handle::<Material>(handle)? {
                        let mut m = material.clone();
                        m.color = color;
                        *local_material = Some(m);
                    } else {
                        let s = match local_shape {
                            Some(s) => s,
                            None => local_shape.insert(
                                world
                                    .get_by_handle::<Shape>(handle)?
                                    .ok_or("Color animation requires material or shape")?
                                    .clone(),
                            ),
                        };
                        s.color = color;
                    }
                }
                AnimationProperty::Roughness => {
                    let m = match local_material {
                        Some(m) => m,
                        None => local_material.insert(
                            world
                                .get_by_handle::<Material>(handle)?
                                .ok_or("Roughness animation requires material")?
                                .clone(),
                        ),
                    };
                    m.roughness = value[0];
                }
                AnimationProperty::Metallic => {
                    let m = match local_material {
                        Some(m) => m,
                        None => local_material.insert(
                            world
                                .get_by_handle::<Material>(handle)?
                                .ok_or("Metallic animation requires material")?
                                .clone(),
                        ),
                    };
                    m.metallic = value[0];
                }
            }
        }
        Ok(())
    }

    for (handle, clip) in world.iter_handles::<AnimationClip>()? {
        let mut local_transform: Option<Transform> = None;
        let mut local_material: Option<Material> = None;
        let mut local_shape: Option<Shape> = None;
        let (mut state, mut state_dirty) = match world.get_by_handle::<AnimationState>(handle)? {
            Some(existing) => (existing.clone(), false),
            None => {
                let initial = AnimationState {
                    playing: clip.autoplay,
                    ..Default::default()
                };
                sample_into(
                    world,
                    handle,
                    clip,
                    initial.position_ticks,
                    &mut local_transform,
                    &mut local_material,
                    &mut local_shape,
                )?;
                (initial, true)
            }
        };

        if state.playing && world.is_entity_active_by_handle(handle)? {
            let duration = clip.duration_ticks;
            let old = state.position_ticks;
            let next = old + 1;
            let wrapped = clip.looped && next >= duration;
            if wrapped {
                state.position_ticks = next % duration;
                state.cycles = state
                    .cycles
                    .checked_add(1)
                    .ok_or("Animation cycle counter overflow")?;
            } else {
                state.position_ticks = next.min(duration);
                if next >= duration {
                    state.playing = false;
                }
            }
            validate_animation_state(&state)?;
            let position = state.position_ticks;
            sample_into(
                world,
                handle,
                clip,
                position,
                &mut local_transform,
                &mut local_material,
                &mut local_shape,
            )?;
            let id = world.entity_id(handle)?.unwrap();
            if !clip.markers.is_empty() {
                for marker in &clip.markers {
                    if (marker.tick > old && marker.tick <= next.min(duration))
                        || (wrapped && marker.tick <= position)
                    {
                        out.emit("animation.marker", id, None, &marker.name);
                    }
                }
            }
            if wrapped {
                out.emit("animation.looped", id, None, "Animation loop completed");
            } else if next >= duration {
                out.emit(
                    "animation.finished",
                    id,
                    None,
                    "Animation reached its final keyframe",
                );
            }
            state_dirty = true;
        }

        if state_dirty {
            state_updates.push((handle, state));
        }
        if let Some(t) = local_transform {
            transform_updates.push((handle, t));
        }
        if let Some(m) = local_material {
            material_updates.push((handle, m));
        }
        if let Some(s) = local_shape {
            shape_updates.push((handle, s));
        }
    }

    if !state_updates.is_empty() {
        out.set_components_by_handle(state_updates)?;
    }
    if !transform_updates.is_empty() {
        out.set_components_by_handle(transform_updates)?;
    }
    if !material_updates.is_empty() {
        out.set_components_by_handle(material_updates)?;
    }
    if !shape_updates.is_empty() {
        out.set_components_by_handle(shape_updates)?;
    }
    Ok(())
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationClip>() {
        return Ok(());
    }
    for (view, clip) in world.iter_views_with::<AnimationClip>() {
        if let Some(state) = view.get::<AnimationState>()
            && state.position_ticks > clip.duration_ticks
        {
            return Err("Animation playback position exceeds clip duration".into());
        }
    }
    Ok(())
}
