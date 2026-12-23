//! Opt-in, fixed-tick camera ownership. Presentation only reads the retained sample.
use crate::{FollowCamera, FollowCameraView};
use engine_core::{
    EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext,
    deferred_commands::EntityLifetime,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const CAMERA_COMPOSITION: &str = "engine.camera_composition@1";
pub const MAX_CAMERA_REQUESTS: usize = 64;
pub const MAX_CAMERA_COMPOSITION_BYTES: usize = 128 * 1024;
const MAX_SERIAL: u64 = 9_007_199_254_740_991;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraTicket {
    pub scene_id: String,
    pub serial: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraSource {
    View { view: FollowCameraView },
    Follow { camera: EntityLifetime },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Owner and live provider pins must be captured from the same current world.
/// Higher priority wins; equal priorities choose the newest ticket.
pub struct CameraOverrideRequest {
    pub owner: EntityLifetime,
    pub source: CameraSource,
    pub priority: i32,
    pub blend_ticks: u32,
}
/// Explicit deterministic recoil or oscillatory shake; no random stream is consumed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraImpulseWave {
    #[default]
    Decay,
    Oscillate {
        cycles: u16,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// World-space translation and orbit-angle offsets, with linear fixed-tick decay.
/// These offsets never feed back into follow smoothing or blend capture.
pub struct CameraImpulseRequest {
    pub owner: EntityLifetime,
    pub translation: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub duration_ticks: u32,
    #[serde(default)]
    pub wave: CameraImpulseWave,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraOverride {
    pub id: CameraTicket,
    pub request: CameraOverrideRequest,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraImpulse {
    pub id: CameraTicket,
    pub request: CameraImpulseRequest,
    pub elapsed_ticks: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraBlend {
    pub from: FollowCameraView,
    pub duration_ticks: u32,
    pub elapsed_ticks: u32,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCompositionState {
    pub serial: u64,
    pub overrides: BTreeMap<u64, CameraOverride>,
    pub impulses: BTreeMap<u64, CameraImpulse>,
    pub active: Option<CameraTicket>,
    pub base: Option<FollowCameraView>,
    pub output: Option<FollowCameraView>,
    pub blend: Option<CameraBlend>,
    pub cut: u64,
    pub exit_blend_ticks: u32,
    pub sampled_translation: [f32; 3],
    pub sampled_yaw: f32,
    pub sampled_pitch: f32,
}

/// Install after FeaturesPlugin. Global pause freezes sampling and decay.
/// Released or expired owners settle at the next positive-time gameplay sample.
pub struct CameraCompositionPlugin;
struct CameraCompositionContract;
impl Plugin for CameraCompositionPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if !b.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "features.follow_camera"))
        {
            return Err("Install FeaturesPlugin before CameraCompositionPlugin".into());
        }
        b.register_resource(
            CAMERA_COMPOSITION,
            CameraCompositionState::default(),
            validate,
        )?;
        b.register_extension("engine.camera_composition_contract@1", serde_json::json!({
            "resource": CAMERA_COMPOSITION, "capacity":MAX_CAMERA_REQUESTS,
            "maximum_bytes":MAX_CAMERA_COMPOSITION_BYTES,
            "sources":"captured view or incarnation-pinned follow camera",
            "priority":"highest priority, newest ticket breaks ties",
            "blend":"interrupt from retained unshaken base; projection change or zero duration cuts",
            "impulses":"world translation and orbit angles; linear envelope with decay or cosine waveform (1..120 cycles)",
            "clock":"positive gameplay ticks; global pause freezes samples",
            "api":["request_camera_override","add_camera_impulse","release_camera_ticket","camera_composition_observation"]
        }), CameraCompositionContract)?;
        b.add_system_read("features.follow_camera", CAMERA_COMPOSITION)?;
        let mut d = SystemDescriptor::new("features.camera_composition")
            .after("features.follow_camera")
            .reads(engine_core::system_access::ENTITIES)
            .reads(crate::FOLLOW_CAMERA)
            .reads(crate::FOLLOW_CAMERA_STATE)
            .reads(crate::CAMERA_SHAKE3D)
            .reads(crate::CAMERA_OBSTRUCTION_STATE)
            .reads("engine.transform3d@1")
            .writes(CAMERA_COMPOSITION);
        if b.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "physics.camera_obstruction"))
        {
            d = d.after("physics.camera_obstruction");
        }
        b.add_parallel_write_system_when(d, is_active, update_parallel)?;
        b.add_restore_validator(validate_world);
        Ok(())
    }
}
pub(crate) fn view_valid(v: &FollowCameraView) -> Result<(), String> {
    if v.target
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000000.)
        || !v.yaw.is_finite()
        || v.yaw.abs() > 100000.
        || !v.pitch.is_finite()
        || v.pitch.abs() > 1.5
        || !v.distance.is_finite()
        || !(0.001..=500.).contains(&v.distance)
        || !v.fov_y.is_finite()
        || !(0.1..=3.).contains(&v.fov_y)
        || !v.ortho_height.is_finite()
        || !(0.1..=4000.).contains(&v.ortho_height)
        || !v.near.is_finite()
        || !(0.001..=100.).contains(&v.near)
        || !v.far.is_finite()
        || v.far <= v.near
        || v.far > 100000.
    {
        return Err("Invalid composed camera view".into());
    }
    Ok(())
}
fn impulse_valid(r: &CameraImpulseRequest) -> Result<(), String> {
    if matches!(r.wave, CameraImpulseWave::Oscillate { cycles } if !(1..=120).contains(&cycles))
        || r.duration_ticks == 0
        || r.duration_ticks > 216000
        || r.translation
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100.)
        || !r.yaw.is_finite()
        || r.yaw.abs() > 1.
        || !r.pitch.is_finite()
        || r.pitch.abs() > 1.
    {
        return Err("Invalid camera impulse bounds".into());
    }
    Ok(())
}
fn validate(s: &CameraCompositionState) -> Result<(), String> {
    if s.serial > MAX_SERIAL
        || s.cut > MAX_SERIAL
        || s.overrides.len() + s.impulses.len() > MAX_CAMERA_REQUESTS
        || s.exit_blend_ticks > 216000
    {
        return Err("Camera composition capacity exceeded".into());
    }
    if crate::json_exceeds_limit(s, MAX_CAMERA_COMPOSITION_BYTES)? {
        return Err("Camera composition byte capacity exceeded".into());
    }
    if s.sampled_translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 6400.)
        || !s.sampled_yaw.is_finite()
        || s.sampled_yaw.abs() > 64.
        || !s.sampled_pitch.is_finite()
        || s.sampled_pitch.abs() > 64.
    {
        return Err("Invalid sampled camera impulse offsets".into());
    }
    if let (Some(base), Some(output)) = (&s.base, &s.output)
        && shifted(
            base.clone(),
            s.sampled_translation,
            s.sampled_yaw,
            s.sampled_pitch,
        ) != *output
    {
        return Err("Camera output differs from retained base and impulse sample".into());
    }
    let mut ids = BTreeSet::new();
    for (n, e) in &s.overrides {
        if *n == 0
            || *n > s.serial
            || e.id.serial != *n
            || !ids.insert(*n)
            || e.request.blend_ticks > 216000
        {
            return Err("Invalid camera override ticket".into());
        }
        if let CameraSource::View { view } = &e.request.source {
            view_valid(view)?;
        }
    }
    for (n, e) in &s.impulses {
        if *n == 0
            || *n > s.serial
            || e.id.serial != *n
            || !ids.insert(*n)
            || e.elapsed_ticks >= e.request.duration_ticks
        {
            return Err("Invalid camera impulse ticket".into());
        }
        impulse_valid(&e.request)?;
    }
    for v in [&s.base, &s.output].into_iter().flatten() {
        view_valid(v)?;
    }
    if let Some(b) = &s.blend {
        view_valid(&b.from)?;
        if b.duration_ticks == 0
            || b.duration_ticks > 216000
            || b.elapsed_ticks >= b.duration_ticks
            || s.base.is_none()
        {
            return Err("Invalid camera blend".into());
        }
    }
    if let Some(a) = &s.active
        && (a.serial == 0 || a.serial > s.serial)
    {
        return Err("Invalid active camera ticket".into());
    }
    if s.output.is_some() != s.base.is_some() {
        return Err("Camera output/base mismatch".into());
    }
    Ok(())
}
fn live(w: &EngineWorld, o: &EntityLifetime) -> bool {
    w.entity_lifetime(&o.entity_id).as_ref() == Some(o)
}
fn state(w: &EngineWorld) -> Result<&CameraCompositionState, String> {
    w.resource::<CameraCompositionState>()
        .ok_or("CameraCompositionPlugin required".into())
}
fn reject_2d(w: &EngineWorld) -> Result<(), String> {
    if w.has_component_type::<engine_core::Camera2d>()
        && w.iter::<engine_core::Camera2d>().next().is_some()
    {
        return Err(
            "Camera composition supports follow/orbit cameras only; remove camera2d".into(),
        );
    }
    Ok(())
}
fn ticket(w: &EngineWorld, s: &mut CameraCompositionState) -> Result<CameraTicket, String> {
    if s.serial >= MAX_SERIAL || s.overrides.len() + s.impulses.len() >= MAX_CAMERA_REQUESTS {
        return Err("Camera ticket capacity exceeded".into());
    }
    s.serial += 1;
    Ok(CameraTicket {
        scene_id: w.scene_id().into(),
        serial: s.serial,
    })
}
pub fn request_camera_override(
    w: &mut EngineWorld,
    r: CameraOverrideRequest,
) -> Result<CameraTicket, String> {
    reject_2d(w)?;
    if !live(w, &r.owner) {
        return Err("Camera override owner expired".into());
    }
    if r.blend_ticks > 216000 {
        return Err("Camera blend duration exceeds 216000".into());
    }
    match &r.source {
        CameraSource::View { view } => view_valid(view)?,
        CameraSource::Follow { camera } => {
            if !live(w, camera) || w.get::<FollowCamera>(&camera.entity_id).is_none() {
                return Err("Camera provider expired or absent".into());
            }
        }
    }
    let mut s = state(w)?.clone();
    let id = ticket(w, &mut s)?;
    s.overrides.insert(
        id.serial,
        CameraOverride {
            id: id.clone(),
            request: r,
        },
    );
    validate(&s)?;
    *w.resource_mut::<CameraCompositionState>().unwrap() = s;
    Ok(id)
}
pub fn add_camera_impulse(
    w: &mut EngineWorld,
    r: CameraImpulseRequest,
) -> Result<CameraTicket, String> {
    reject_2d(w)?;
    if !live(w, &r.owner) {
        return Err("Camera impulse owner expired".into());
    }
    impulse_valid(&r)?;
    let mut s = state(w)?.clone();
    let id = ticket(w, &mut s)?;
    s.impulses.insert(
        id.serial,
        CameraImpulse {
            id: id.clone(),
            request: r,
            elapsed_ticks: 0,
        },
    );
    validate(&s)?;
    *w.resource_mut::<CameraCompositionState>().unwrap() = s;
    Ok(id)
}
pub fn release_camera_ticket(w: &mut EngineWorld, id: &CameraTicket) -> Result<bool, String> {
    if id.scene_id != w.scene_id() {
        return Ok(false);
    }
    let s = w
        .resource_mut::<CameraCompositionState>()
        .ok_or("CameraCompositionPlugin required")?;
    Ok(s.overrides.remove(&id.serial).is_some() || s.impulses.remove(&id.serial).is_some())
}
pub fn camera_composition_observation(w: &EngineWorld) -> Option<&CameraCompositionState> {
    w.resource()
}
pub fn composed_camera_view(w: &EngineWorld) -> Option<&FollowCameraView> {
    w.resource::<CameraCompositionState>()?.output.as_ref()
}
pub fn composed_camera_view_read<'a>(
    w: &'a engine_core::ReadWorld<'_>,
) -> Result<Option<&'a FollowCameraView>, String> {
    if !w.is_resource_registered::<CameraCompositionState>() {
        return Ok(None);
    }
    Ok(w.resource::<CameraCompositionState>()?
        .and_then(|s| s.output.as_ref()))
}
pub fn camera_composition_active(w: &EngineWorld) -> bool {
    composed_camera_view(w).is_some()
}
pub fn camera_composition_cut(w: &EngineWorld) -> u64 {
    w.resource::<CameraCompositionState>().map_or(0, |s| s.cut)
}
pub fn camera_composition_cut_read(w: &engine_core::ReadWorld<'_>) -> Result<u64, String> {
    if !w.is_resource_registered::<CameraCompositionState>() {
        return Ok(0);
    }
    Ok(w.resource::<CameraCompositionState>()?.map_or(0, |s| s.cut))
}
fn live_read(w: &engine_core::ReadWorld<'_>, o: &EntityLifetime) -> Result<bool, String> {
    Ok(w.entity_lifetime(&o.entity_id)?.as_ref() == Some(o))
}
fn winner_read<'a>(
    w: &'a engine_core::ReadWorld<'_>,
) -> Result<Option<&'a CameraOverride>, String> {
    let Some(state) = w.resource::<CameraCompositionState>()? else {
        return Ok(None);
    };
    let mut best: Option<&CameraOverride> = None;
    for e in state.overrides.values() {
        let owner_live = live_read(w, &e.request.owner)?;
        let source_live = match &e.request.source {
            CameraSource::Follow { camera } => {
                live_read(w, camera)? && w.get::<FollowCamera>(&camera.entity_id)?.is_some()
            }
            _ => true,
        };
        if owner_live
            && source_live
            && best.is_none_or(|b| {
                (e.request.priority, e.id.serial) > (b.request.priority, b.id.serial)
            })
        {
            best = Some(e);
        }
    }
    Ok(best)
}
pub(crate) fn selected_camera_provider_read(
    w: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<bool, String> {
    if !w.is_resource_registered::<CameraCompositionState>() {
        return Ok(false);
    }
    Ok(winner_read(w)?.is_some_and(
        |e| matches!(&e.request.source, CameraSource::Follow { camera } if camera.entity_id == id),
    ))
}
fn winner(w: &EngineWorld) -> Option<&CameraOverride> {
    w.resource::<CameraCompositionState>()?
        .overrides
        .values()
        .filter(|e| {
            live(w, &e.request.owner)
                && match &e.request.source {
                    CameraSource::Follow { camera } => {
                        live(w, camera) && w.get::<FollowCamera>(&camera.entity_id).is_some()
                    }
                    _ => true,
                }
        })
        .max_by_key(|e| (e.request.priority, e.id.serial))
}
pub(crate) fn selected_camera_provider(w: &EngineWorld, id: &str) -> bool {
    winner(w).is_some_and(
        |e| matches!(&e.request.source,CameraSource::Follow{camera} if camera.entity_id==id),
    )
}
fn interpolate(a: &FollowCameraView, b: &FollowCameraView, t: f32) -> FollowCameraView {
    // Preserve the exact captured endpoints, including large coordinates where
    // a + (b - a) can lose low bits through cancellation.
    if t >= 1. {
        return b.clone();
    }
    if t <= 0. {
        return a.clone();
    }
    let wrap = |yaw: f32| {
        (yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
    };
    let start_yaw = wrap(a.yaw);
    let end_yaw = wrap(b.yaw);
    let l = |a: f32, b: f32| a + (b - a) * t;
    FollowCameraView {
        target: std::array::from_fn(|i| l(a.target[i], b.target[i])),
        // Work in a bounded angular frame, rather than adding a short arc to
        // an authored yaw already at its accepted numeric limit.
        yaw: wrap(start_yaw + wrap(end_yaw - start_yaw) * t),
        pitch: l(a.pitch, b.pitch),
        distance: l(a.distance, b.distance),
        fov_y: l(a.fov_y, b.fov_y),
        projection: b.projection,
        ortho_height: l(a.ortho_height, b.ortho_height),
        near: l(a.near, b.near),
        far: l(a.far, b.far),
    }
}
fn shifted(
    mut v: FollowCameraView,
    translation: [f32; 3],
    yaw: f32,
    pitch: f32,
) -> FollowCameraView {
    for (i, t) in translation.iter().enumerate() {
        v.target[i] = (v.target[i] + t).clamp(-100000000., 100000000.);
    }
    v.yaw = (v.yaw + yaw).clamp(-100000., 100000.);
    v.pitch = (v.pitch + pitch).clamp(-1.5, 1.5);
    v
}
fn state_is_idle(retained: &CameraCompositionState) -> bool {
    retained.overrides.is_empty()
        && retained.impulses.is_empty()
        && retained.active.is_none()
        && retained.base.is_none()
        && retained.output.is_none()
        && retained.blend.is_none()
        && retained.sampled_translation == [0.; 3]
        && retained.sampled_yaw == 0.
        && retained.sampled_pitch == 0.
}
fn is_active(w: &EngineWorld, context: &TickContext) -> bool {
    context.dt > 0.
        && w.resource::<CameraCompositionState>()
            .is_none_or(|retained| !state_is_idle(retained))
}
fn update_parallel(
    w: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if context.dt <= 0. {
        return Ok(());
    }
    let retained = w
        .resource::<CameraCompositionState>()?
        .ok_or("CameraCompositionPlugin required")?;
    if state_is_idle(retained) {
        return Ok(());
    }
    let selected = winner_read(w)?.cloned();
    let raw = crate::camera::base_follow_camera_view_read(w)?;
    let destination = match &selected {
        Some(e) => match &e.request.source {
            CameraSource::View { view } => Some(view.clone()),
            CameraSource::Follow { camera } => {
                crate::camera::follow_camera_view_for_entity_read(w, &camera.entity_id)?
            }
        },
        None => raw.clone(),
    };
    let mut s = retained.clone();
    let mut keep_overrides = BTreeMap::new();
    for (k, e) in s.overrides {
        let keep = live_read(w, &e.request.owner)?
            && match &e.request.source {
                CameraSource::Follow { camera } => {
                    live_read(w, camera)? && w.get::<FollowCamera>(&camera.entity_id)?.is_some()
                }
                _ => true,
            };
        if keep {
            keep_overrides.insert(k, e);
        }
    }
    s.overrides = keep_overrides;
    let mut keep_impulses = BTreeMap::new();
    for (k, e) in s.impulses {
        if live_read(w, &e.request.owner)? {
            keep_impulses.insert(k, e);
        }
    }
    s.impulses = keep_impulses;
    let previous_cut = s.cut;
    let next = selected.as_ref().map(|e| e.id.clone());
    if s.active != next {
        let duration = selected
            .as_ref()
            .map_or(s.exit_blend_ticks, |e| e.request.blend_ticks);
        s.exit_blend_ticks = selected.as_ref().map_or(0, |e| e.request.blend_ticks);
        s.blend = match (s.base.as_ref().or(raw.as_ref()), &destination) {
            (Some(a), Some(b)) if duration > 0 && a.projection == b.projection => {
                Some(CameraBlend {
                    from: a.clone(),
                    duration_ticks: duration,
                    elapsed_ticks: 0,
                })
            }
            _ => {
                s.cut = s
                    .cut
                    .checked_add(1)
                    .filter(|v| *v <= MAX_SERIAL)
                    .ok_or("Camera cut serial exhausted")?;
                None
            }
        };
        s.active = next;
    }
    if let (Some(previous), Some(destination)) = (&s.base, &destination)
        && previous.projection != destination.projection
    {
        s.blend = None;
        if s.cut == previous_cut {
            s.cut = s
                .cut
                .checked_add(1)
                .filter(|v| *v <= MAX_SERIAL)
                .ok_or("Camera cut serial exhausted")?;
        }
    }
    if destination.is_none() {
        s.blend = None;
    }
    let mut base = destination.map(|d| {
        if let Some(b) = &mut s.blend {
            b.elapsed_ticks += 1;
            interpolate(
                &b.from,
                &d,
                b.elapsed_ticks as f32 / b.duration_ticks as f32,
            )
        } else {
            d
        }
    });
    if s.blend
        .as_ref()
        .is_some_and(|b| b.elapsed_ticks >= b.duration_ticks)
    {
        s.blend = None;
    }
    let active = s.active.is_some() || s.blend.is_some() || !s.impulses.is_empty();
    let mut translation = [0.; 3];
    let mut yaw = 0.;
    let mut pitch = 0.;
    for e in s.impulses.values_mut() {
        let phase = e.elapsed_ticks as f32 / e.request.duration_ticks as f32;
        let wave = match e.request.wave {
            CameraImpulseWave::Decay => 1.,
            CameraImpulseWave::Oscillate { cycles } => {
                libm::cosf(std::f32::consts::TAU * cycles as f32 * phase)
            }
        };
        let f = (1. - phase) * wave;
        for (i, t) in translation.iter_mut().enumerate() {
            *t += e.request.translation[i] * f;
        }
        yaw += e.request.yaw * f;
        pitch += e.request.pitch * f;
        e.elapsed_ticks += 1;
    }
    s.sampled_translation = translation;
    s.sampled_yaw = yaw;
    s.sampled_pitch = pitch;
    s.impulses
        .retain(|_, e| e.elapsed_ticks < e.request.duration_ticks);
    let output = if active {
        base.clone().map(|v| shifted(v, translation, yaw, pitch))
    } else {
        base = None;
        None
    };
    s.base = base;
    s.output = output;
    validate(&s)?;
    out.set_resource(s)
}
fn validate_world(w: &EngineWorld) -> Result<(), String> {
    let s = state(w)?;
    validate(s)?;
    if !s.overrides.is_empty() || !s.impulses.is_empty() || s.output.is_some() {
        reject_2d(w)?;
    }
    for e in s.overrides.values() {
        if e.id.scene_id != w.scene_id() {
            return Err("Camera ticket scene differs".into());
        }
        w.validate_entity_lifetime_history(&e.request.owner)?;
        if let CameraSource::Follow { camera } = &e.request.source {
            w.validate_entity_lifetime_history(camera)?;
        }
    }
    for e in s.impulses.values() {
        if e.id.scene_id != w.scene_id() {
            return Err("Camera ticket scene differs".into());
        }
        w.validate_entity_lifetime_history(&e.request.owner)?;
    }
    if s.active
        .as_ref()
        .is_some_and(|id| id.scene_id != w.scene_id())
    {
        return Err("Active camera scene differs".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(yaw: f32, x: f32) -> FollowCameraView {
        FollowCameraView {
            target: [x, 0., 0.],
            yaw,
            pitch: 0.4,
            distance: 7.,
            fov_y: 1.,
            projection: crate::FollowCameraProjection::Perspective,
            ortho_height: 22.,
            near: 0.05,
            far: 4000.,
        }
    }
    #[test]
    fn extreme_valid_yaws_remain_bounded_during_short_arc_blends() {
        for (a, b) in [(100000., -100000.), (-100000., 100000.)] {
            let start = view(a, 100000000.);
            let end = view(b, -100000000.);
            view_valid(&start).unwrap();
            view_valid(&end).unwrap();
            for tick in 1..100 {
                let sample = interpolate(&start, &end, tick as f32 / 100.);
                view_valid(&sample).unwrap();
                assert!(sample.yaw.abs() <= std::f32::consts::PI);
            }
        }
    }
    #[test]
    fn blend_completion_retains_exact_destination_bits() {
        let start = view(100000., 100000000.);
        let end = view(-100000., 1.);
        assert_eq!(interpolate(&start, &end, 1.), end);
        assert_eq!(interpolate(&start, &end, 1.5), end);
        assert_eq!(interpolate(&start, &end, 0.), start);
    }
}
