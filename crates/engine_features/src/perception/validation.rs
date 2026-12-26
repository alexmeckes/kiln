use super::*;
use engine_core::{EngineWorld, MAX_TICK};
use glam::{Mat4, Quat, Vec3};

static PERCEPTION_SOURCE_HASH_CACHE: crate::SourceHashCache<Perception> =
    crate::SourceHashCache::new();

pub(super) fn source_hash(s: &Perception) -> Result<String, String> {
    PERCEPTION_SOURCE_HASH_CACHE.get_or_compute(
        s,
        |cached, query| cached == query,
        Clone::clone,
        engine_core::canonical_hash,
    )
}

pub(super) fn source_hash_matches(s: &Perception, expected: &str) -> Result<bool, String> {
    PERCEPTION_SOURCE_HASH_CACHE.matches_hash(
        s,
        expected,
        |cached, query| cached == query,
        Clone::clone,
        engine_core::canonical_hash,
    )
}

fn uuid(id: &str) -> bool {
    if engine_model::is_canonical_uuid(id) {
        return true;
    }
    uuid::Uuid::parse_str(id).is_ok()
}
pub(super) fn position(p: [f32; 3]) -> Result<(), String> {
    if p.iter().any(|v| !v.is_finite() || v.abs() > 100000.) {
        Err("Perception positions must be finite within +/-100000m".into())
    } else {
        Ok(())
    }
}
pub(super) fn source(s: &Perception) -> Result<(), String> {
    if !s.range.is_finite()
        || !(0.001..=10000.).contains(&s.range)
        || !s.cone_cos.is_finite()
        || !(-1. ..=1.).contains(&s.cone_cos)
        || !Vec3::from_array(s.forward).is_finite()
        || (Vec3::from_array(s.forward).length_squared() - 1.).abs() > 0.0001
        || (s.dimension == PerceptionDimension::Xy && s.forward[2] != 0.)
        || !(1..=216000).contains(&s.memory_ticks)
    {
        return Err("Invalid perception range/cone/unit forward/memory bounds".into());
    }
    Ok(())
}
pub(super) fn sound(s: &PerceptionSound) -> Result<(), String> {
    position(s.position)?;
    if !uuid(&s.source)
        || s.serial > MAX_TICK
        || s.delivery_tick > MAX_TICK
        || !s.radius.is_finite()
        || !(0.001..=10000.).contains(&s.radius)
        || !s.strength.is_finite()
        || !(0. ..=1.).contains(&s.strength)
    {
        return Err("Invalid perception sound".into());
    }
    Ok(())
}
pub(super) fn sounds(s: &PerceptionSounds) -> Result<(), String> {
    if s.next_serial > MAX_TICK
        || s.pending.len() > 64
        || s.pending.iter().any(|e| e.serial >= s.next_serial)
        || s.pending
            .windows(2)
            .any(|s| s[0].serial >= s[1].serial || s[0].delivery_tick > s[1].delivery_tick)
    {
        return Err("Invalid bounded sound queue".into());
    }
    for e in &s.pending {
        sound(e)?;
    }
    Ok(())
}
fn memories(ms: &[PerceptionMemory]) -> Result<(), String> {
    if ms.len() > 16 || ms.windows(2).any(|m| m[0].target >= m[1].target) {
        return Err("Memory ordering/capacity invalid".into());
    }
    for m in ms {
        position(m.position)?;
        if !uuid(&m.target)
            || m.age_ticks > 216000
            || !m.strength.is_finite()
            || !(0. ..=1.).contains(&m.strength)
            || !m.awareness.is_finite()
            || !(0. ..=1.).contains(&m.awareness)
            || (m.visible && m.heard)
        {
            return Err("Invalid perception memory".into());
        }
    }
    Ok(())
}
pub(super) fn state(s: &PerceptionState) -> Result<(), String> {
    if !crate::asset_id(&s.source_hash) || s.sampled_tick > MAX_TICK {
        return Err("Invalid perception source/clock".into());
    }
    memories(&s.previous)?;
    memories(&s.memories)?;
    if let Some(f) = &s.frame {
        sample_frame(f)?;
        for e in &f.sounds {
            if e.delivery_tick != s.sampled_tick {
                return Err("Sound sample tick mismatch".into());
            }
        }
    }
    Ok(())
}
pub(super) fn sample_frame(f: &PerceptionFrame) -> Result<(), String> {
    position(f.origin)?;
    if !Vec3::from_array(f.forward).is_finite()
        || (Vec3::from_array(f.forward).length_squared() - 1.).abs() > 0.0001
        || f.sight.len() > 128
        || f.sounds.len() > 64
        || f.sight.windows(2).any(|s| s[0].target >= s[1].target)
        || f.sounds.windows(2).any(|s| s[0].serial >= s[1].serial)
    {
        return Err("Invalid bounded perception frame".into());
    }
    for p in &f.sight {
        position(p.position)?;
        if !uuid(&p.target) {
            return Err("Invalid sight UUID".into());
        }
    }
    for sound in &f.sounds {
        self::sound(sound)?;
    }
    Ok(())
}
pub(super) fn sight_source(source: &Perception, frame: &PerceptionFrame) -> Result<(), String> {
    if source.dimension == PerceptionDimension::Xy && frame.forward[2] != 0. {
        return Err("XY perception direction must be planar".into());
    }
    if !source.occlusion && frame.sight.iter().any(|s| s.blocked) {
        return Err("Unoccluded sight cannot retain blocked rays".into());
    }
    Ok(())
}
pub(super) fn pair(source: &Perception, s: &PerceptionState) -> Result<(), String> {
    self::source(source)?;
    state(s)?;
    if !source_hash_matches(source, &s.source_hash)? {
        return Err(
            "Perception source changed; remove runtime state through explicit reset".into(),
        );
    }
    if let Some(frame) = &s.frame {
        for m in &s.previous {
            if m.age_ticks >= source.memory_ticks
                || m.awareness
                    != m.strength * (1. - m.age_ticks as f32 / source.memory_ticks as f32)
                || ((m.visible || m.heard) && m.age_ticks != 0)
            {
                return Err("Prior memory inconsistent with source".into());
            }
        }
        sight_source(source, frame)?;
        let (memories, selected) = runtime::resolve(source, &s.previous, frame);
        if memories != s.memories || selected != s.selected {
            return Err("Perception replay disagrees with memory/selection".into());
        }
    } else if !s.previous.is_empty() || !s.memories.is_empty() || s.selected.is_some() {
        return Err("Uninitialized perception retains observations".into());
    }
    Ok(())
}
pub(super) fn capacities(w: &EngineWorld) -> Result<(), String> {
    if w.iter_handles::<Perception>().count() > 32
        || w.iter_handles::<PerceptionTarget>().count() > 128
    {
        return Err("Perception capacity exceeded".into());
    }
    Ok(())
}
pub(super) fn provider(
    w: &EngineWorld,
    s: &Perception,
) -> Result<Option<PerceptionRayQuery>, String> {
    if !s.occlusion {
        return Ok(None);
    }
    match s.dimension {
        PerceptionDimension::Xy => w.extension::<PerceptionQuery2d>().map(|q| q.blocked),
        PerceptionDimension::Xyz => w.extension::<PerceptionQuery3d>().map(|q| q.blocked),
    }
    .map(Some)
    .ok_or("Perception occlusion requires matching physics plugin".into())
}
pub(super) fn provider_batch(
    w: &EngineWorld,
    s: &Perception,
) -> Result<Option<PerceptionRayBatchQuery>, String> {
    if !s.occlusion {
        return Ok(None);
    }
    match s.dimension {
        PerceptionDimension::Xy => w.extension::<PerceptionQuery2d>().map(|q| q.blocked_batch),
        PerceptionDimension::Xyz => w.extension::<PerceptionQuery3d>().map(|q| q.blocked_batch),
    }
    .map(Some)
    .ok_or("Perception occlusion requires matching physics plugin".into())
}
pub(super) fn capacities_read(w: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    if w.iter_handles::<Perception>()?.count() > 32
        || w.iter_handles::<PerceptionTarget>()?.count() > 128
    {
        return Err("Perception capacity exceeded".into());
    }
    Ok(())
}
pub(super) fn provider_read(
    w: &engine_core::ReadWorld<'_>,
    s: &Perception,
) -> Result<Option<PerceptionRayQuery>, String> {
    if !s.occlusion {
        return Ok(None);
    }
    match s.dimension {
        PerceptionDimension::Xy => w.extension::<PerceptionQuery2d>().map(|q| q.blocked),
        PerceptionDimension::Xyz => w.extension::<PerceptionQuery3d>().map(|q| q.blocked),
    }
    .map(Some)
    .ok_or("Perception occlusion requires matching physics plugin".into())
}
pub(super) fn provider_batch_read(
    w: &engine_core::ReadWorld<'_>,
    s: &Perception,
) -> Result<Option<PerceptionRayBatchQuery>, String> {
    if !s.occlusion {
        return Ok(None);
    }
    match s.dimension {
        PerceptionDimension::Xy => w.extension::<PerceptionQuery2d>().map(|q| q.blocked_batch),
        PerceptionDimension::Xyz => w.extension::<PerceptionQuery3d>().map(|q| q.blocked_batch),
    }
    .map(Some)
    .ok_or("Perception occlusion requires matching physics plugin".into())
}
pub(super) fn world(w: &EngineWorld) -> Result<(), String> {
    capacities(w)?;
    for (handle, source) in w.iter_handles::<Perception>() {
        let id = w.entity_id(handle).unwrap();
        frame(w.world_matrix(id)?, source)?;
    }
    for (handle, _) in w.iter_handles::<PerceptionTarget>() {
        let id = w.entity_id(handle).unwrap();
        position(w.world_matrix(id)?.transform_point3(Vec3::ZERO).to_array())?;
    }
    let sounds = w
        .resource::<PerceptionSounds>()
        .ok_or("Missing sound queue")?;
    self::sounds(sounds)?;
    if sounds
        .pending
        .iter()
        .any(|s| s.delivery_tick < w.tick() || s.delivery_tick > w.tick().saturating_add(1))
    {
        return Err("Pending perception sound clock mismatch".into());
    }
    for (handle, state) in w.iter_handles::<PerceptionState>() {
        let source = w
            .get_by_handle::<Perception>(handle)
            .ok_or("Orphan perception state")?;
        pair(source, state)?;
        provider(w, source)?;
        if state.sampled_tick > w.tick()
            || (state.frame.is_some() && state.sampled_tick == w.tick())
        {
            return Err("Perception sample from future".into());
        }
    }
    for (handle, _) in w.iter_handles::<Perception>() {
        if w.get_by_handle::<PerceptionState>(handle).is_none() {
            return Err("Missing perception state".into());
        }
    }
    super::budgeted::restored(w)
}

// Source admission and runtime validation use the same composed frame contract.
pub(super) fn frame(matrix: Mat4, source: &Perception) -> Result<([f32; 3], [f32; 3]), String> {
    let origin = matrix.transform_point3(Vec3::ZERO);
    position(origin.to_array())?;
    let forward = runtime::planar(
        matrix.transform_vector3(source.forward.into()),
        source.dimension,
    );
    if !forward.is_finite()
        || !forward.length_squared().is_finite()
        || forward.length_squared() < 1e-12
    {
        return Err("Perception composed forward collapses or overflows".into());
    }
    Ok((origin.to_array(), forward.normalize().to_array()))
}
fn scene_matrix(scene: &engine_model::Scene, id: &str) -> Result<Mat4, String> {
    let mut chain = vec![];
    let mut current = Some(id);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(id) = current {
        if !seen.insert(id) || seen.len() > 256 {
            return Err("Perception hierarchy cyclic or too deep".into());
        }
        let entity = scene
            .entities
            .get(id)
            .ok_or("Missing perception ancestor")?;
        let t: engine_core::Transform = entity
            .components
            .get(engine_model::TRANSFORM)
            .map(serde::Deserialize::deserialize)
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        chain.push(t);
        current = entity.parent.as_deref();
    }
    let mut matrix = Mat4::IDENTITY;
    for t in chain.into_iter().rev() {
        matrix *= Mat4::from_scale_rotation_translation(
            t.scale.into(),
            Quat::from_array(t.rotation),
            t.translation.into(),
        );
    }
    Ok(matrix)
}
pub(super) fn scene(scene: &engine_model::Scene) -> Result<(), String> {
    let mut sensors = 0;
    let mut targets = 0;
    for (id, e) in &scene.entities {
        if let Some(v) = e.components.get(PERCEPTION) {
            sensors += 1;
            let source: Perception =
                serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
            self::source(&source)?;
            frame(scene_matrix(scene, id)?, &source)?;
        }
        if e.components.contains_key(PERCEPTION_TARGET) {
            targets += 1;
            position(
                scene_matrix(scene, id)?
                    .transform_point3(Vec3::ZERO)
                    .to_array(),
            )?;
        }
    }
    if sensors > 32 || targets > 128 {
        return Err("At most32 sensors and128 targets".into());
    }
    Ok(())
}
