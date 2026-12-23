use super::*;
use engine_core::{EngineWorld, EntityHandle, TickContext};
use glam::Vec3;
use std::collections::BTreeMap;

/// Minimum active sensors before resolving memories and validating states in parallel.
const PARALLEL_PERCEPTION_RESOLVE_THRESHOLD: usize = 4;

pub fn emit_perception_sound(
    world: &mut EngineWorld,
    source: &str,
    position: [f32; 3],
    radius: f32,
    strength: f32,
    groups: u32,
) -> Result<u64, String> {
    if !world.contains(source) {
        return Err("Sound source must be a live entity at emission".into());
    }
    let pending = world
        .resource::<PerceptionSounds>()
        .ok_or("Missing perception sound queue")?;
    if pending.pending.len() >= 64 {
        return Err("Perception sound queue capacity64 exceeded".into());
    }
    let serial = pending.next_serial;
    let event = PerceptionSound {
        serial,
        delivery_tick: world
            .tick()
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Sound clock exhausted")?,
        source: source.into(),
        position,
        radius,
        strength,
        groups,
    };
    validation::sound(&event)?;
    let next = serial
        .checked_add(1)
        .filter(|v| *v <= engine_core::MAX_TICK)
        .ok_or("Sound serial exhausted")?;
    let pending = world.resource_mut::<PerceptionSounds>().unwrap();
    pending.pending.push(event);
    pending.next_serial = next;
    Ok(serial)
}
pub fn inspect_perception(world: &EngineWorld, id: &str) -> Result<PerceptionState, String> {
    let source = world
        .get::<Perception>(id)
        .ok_or("Missing perception sensor")?;
    let state = world
        .get::<PerceptionState>(id)
        .ok_or("Missing perception state; install PerceptionPlugin")?;
    validation::pair(source, state)?;
    Ok(state.clone())
}
/// Fixed-tick behavior readers must never see a partially produced current frame.
pub fn perception_observation(
    world: &EngineWorld,
    id: &str,
    tick: u64,
) -> Result<Option<PerceptionState>, String> {
    let state = inspect_perception(world, id)?;
    if tick != world.tick() {
        return Err("Perception reads need current fixed tick".into());
    }
    Ok((state.frame.is_some() && state.sampled_tick < tick).then_some(state))
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    validation::capacities(world)?;
    let mut missing = Vec::new();
    for (handle, source) in world.iter_handles::<Perception>() {
        validation::source(source)?;
        validation::provider(world, source)?;
        if let Some(state) = world.get_by_handle::<PerceptionState>(handle) {
            validation::pair(source, state)?;
        } else {
            missing.push(handle);
        }
    }
    for handle in missing {
        let id = world.entity_id(handle).unwrap().to_owned();
        let state = empty_state(world, &id)?;
        world.insert(&id, state)?;
    }
    super::budgeted::synchronize(world)
}
pub(super) fn empty_state(world: &EngineWorld, id: &str) -> Result<PerceptionState, String> {
    let source = world
        .get::<Perception>(id)
        .ok_or("Missing perception source")?;
    Ok(PerceptionState {
        source_hash: validation::source_hash(source)?,
        sampled_tick: world.tick(),
        frame: None,
        previous: vec![],
        memories: vec![],
        selected: None,
    })
}
pub(super) fn planar(mut v: Vec3, dimension: PerceptionDimension) -> Vec3 {
    if dimension == PerceptionDimension::Xy {
        v.z = 0.;
    }
    v
}
/// Replay the bounded observation without querying a mutable world. Physical
/// blocked bits are sampled solver observations; geometry/cone/memory policy is shared.
pub(super) fn resolve(
    source: &Perception,
    previous: &[PerceptionMemory],
    frame: &PerceptionFrame,
) -> (Vec<PerceptionMemory>, Option<String>) {
    let mut memories: BTreeMap<String, PerceptionMemory> = previous
        .iter()
        .filter_map(|m| {
            let mut m = m.clone();
            m.age_ticks = m.age_ticks.saturating_add(1);
            m.visible = false;
            m.heard = false;
            (m.age_ticks < source.memory_ticks).then_some((m.target.clone(), m))
        })
        .collect();
    let origin = Vec3::from_array(frame.origin);
    let forward = Vec3::from_array(frame.forward);
    for sample in &frame.sight {
        let delta = planar(Vec3::from_array(sample.position) - origin, source.dimension);
        let distance = delta.length();
        if distance <= source.range
            && (distance < 1e-6 || delta.dot(forward) >= distance * source.cone_cos)
            && !sample.blocked
        {
            memories.insert(
                sample.target.clone(),
                PerceptionMemory {
                    target: sample.target.clone(),
                    position: sample.position,
                    age_ticks: 0,
                    strength: 1.,
                    awareness: 1.,
                    visible: true,
                    heard: false,
                },
            );
        }
    }
    for sound in &frame.sounds {
        let distance = planar(Vec3::from_array(sound.position) - origin, source.dimension).length();
        if sound.groups & source.hearing_mask == 0
            || distance >= sound.radius
            || sound.strength == 0.
        {
            continue;
        }
        let strength = sound.strength * (1. - distance / sound.radius);
        let old = memories.get(&sound.source);
        if old.is_some_and(|m| m.visible || (m.heard && m.strength >= strength)) {
            continue;
        }
        memories.insert(
            sound.source.clone(),
            PerceptionMemory {
                target: sound.source.clone(),
                position: sound.position,
                age_ticks: 0,
                strength,
                awareness: strength,
                visible: false,
                heard: true,
            },
        );
    }
    let mut memories: Vec<_> = memories.into_values().collect();
    for m in &mut memories {
        m.awareness = m.strength * (1. - m.age_ticks as f32 / source.memory_ticks as f32);
    }
    // Explicit selection/truncation policy: strongest knowledge, nearest known
    // position, then UUID. No dependence on ECS insertion order or event-ring loss.
    memories.sort_by(|a, b| {
        b.awareness
            .total_cmp(&a.awareness)
            .then_with(|| {
                let distance = |m: &PerceptionMemory| {
                    planar(Vec3::from_array(m.position) - origin, source.dimension).length_squared()
                };
                distance(a).total_cmp(&distance(b))
            })
            .then_with(|| a.target.cmp(&b.target))
    });
    memories.truncate(16);
    let selected = memories.first().map(|m| m.target.clone());
    memories.sort_by(|a, b| a.target.cmp(&b.target));
    (memories, selected)
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let has_perception = world.has_component_type::<Perception>();
    let has_any_component = has_perception
        || world.has_component_type::<PerceptionState>()
        || world.has_component_type::<PerceptionTarget>();
    if !has_any_component
        && super::budgeted::inspect_perception_budget(world).is_none()
        && world
            .resource::<PerceptionSounds>()
            .is_some_and(|s| s.pending.is_empty())
    {
        return Ok(());
    }
    initialize(world)?;
    let sounds: Vec<_> = {
        let pending = world
            .resource::<PerceptionSounds>()
            .ok_or("Missing perception queue")?;
        validation::sounds(pending)?;
        pending
            .pending
            .iter()
            .filter(|s| s.delivery_tick <= context.tick)
            .cloned()
            .collect()
    };
    let sensors: Vec<(EntityHandle, String)> = if has_perception {
        world
            .iter_handles::<Perception>()
            .map(|(handle, _)| (handle, world.entity_id(handle).unwrap().to_owned()))
            .collect()
    } else {
        Vec::new()
    };
    let mut targets = super::targets::capture_targets(world)?;
    let ids_only: Vec<String> = sensors.iter().map(|(_, id)| id.clone()).collect();
    let mut pass = super::budgeted::plan(world, &ids_only, targets.len())?;

    struct SensorWork {
        handle: EntityHandle,
        id: String,
        origin: [f32; 3],
        forward: [f32; 3],
        sight: Vec<PerceptionSightSample>,
        frame: Option<PerceptionFrame>,
        previous: Vec<PerceptionMemory>,
        state: Option<PerceptionState>,
    }

    let mut work: Vec<SensorWork> = Vec::with_capacity(sensors.len());
    let mut xy_rays: Vec<PerceptionRay> = Vec::new();
    let mut xy_slots: Vec<(usize, usize)> = Vec::new();
    let mut xy_batch: Option<PerceptionRayBatchQuery> = None;
    let mut xyz_rays: Vec<PerceptionRay> = Vec::new();
    let mut xyz_slots: Vec<(usize, usize)> = Vec::new();
    let mut xyz_batch: Option<PerceptionRayBatchQuery> = None;

    for (handle, id) in sensors {
        let source = world.get_by_handle::<Perception>(handle).unwrap();
        let (origin_arr, forward_arr) = validation::frame(world.world_matrix(&id)?, source)?;
        let origin = Vec3::from_array(origin_arr);
        let forward = Vec3::from_array(forward_arr);
        let batch_query = validation::provider_batch(world, source)?;
        let sensor_idx = work.len();
        let mut sight = Vec::new();
        if pass.as_ref().is_none_or(|p| p.samples(&id)) {
            sight.reserve(targets.len());
            for target in &mut targets {
                if target.id == id || !target.enabled || target.groups & source.target_mask == 0 {
                    continue;
                }
                let position = Vec3::from_array(target.position()?);
                let delta = planar(position - origin, source.dimension);
                let distance = delta.length();
                let in_cone = distance <= source.range
                    && (distance < 1e-6 || delta.dot(forward) >= distance * source.cone_cos);
                let sight_idx = sight.len();
                if in_cone
                    && distance > 0.0002
                    && let Some(batch_fn) = batch_query
                {
                    let ray = PerceptionRay {
                        origin: (planar(origin, source.dimension) + delta / distance * 0.0001)
                            .to_array(),
                        direction: (delta / distance).to_array(),
                        max_distance: distance - 0.0002,
                        memberships: source.memberships,
                        filter: source.filter,
                        excluded_entities: vec![id.clone(), target.id.clone()],
                    };
                    match source.dimension {
                        PerceptionDimension::Xy => {
                            xy_batch = Some(batch_fn);
                            xy_rays.push(ray);
                            xy_slots.push((sensor_idx, sight_idx));
                        }
                        PerceptionDimension::Xyz => {
                            xyz_batch = Some(batch_fn);
                            xyz_rays.push(ray);
                            xyz_slots.push((sensor_idx, sight_idx));
                        }
                    }
                }
                sight.push(PerceptionSightSample {
                    target: target.id.clone(),
                    position: position.to_array(),
                    blocked: false,
                });
            }
        }
        let previous = world
            .get_by_handle::<PerceptionState>(handle)
            .unwrap()
            .memories
            .clone();
        work.push(SensorWork {
            handle,
            id,
            origin: origin_arr,
            forward: forward_arr,
            sight,
            frame: None,
            previous,
            state: None,
        });
    }

    if let Some(batch_fn) = xy_batch
        && !xy_rays.is_empty()
    {
        let blocked = batch_fn(world, &xy_rays)?;
        for (&(sensor_idx, sight_idx), is_blocked) in xy_slots.iter().zip(blocked) {
            work[sensor_idx].sight[sight_idx].blocked = is_blocked;
        }
    }
    if let Some(batch_fn) = xyz_batch
        && !xyz_rays.is_empty()
    {
        let blocked = batch_fn(world, &xyz_rays)?;
        for (&(sensor_idx, sight_idx), is_blocked) in xyz_slots.iter().zip(blocked) {
            work[sensor_idx].sight[sight_idx].blocked = is_blocked;
        }
    }

    for item in &mut work {
        if item.sight.windows(2).any(|w| w[0].target > w[1].target) {
            item.sight.sort_by(|a, b| a.target.cmp(&b.target));
        }
        let frame = PerceptionFrame {
            origin: item.origin,
            forward: item.forward,
            sight: std::mem::take(&mut item.sight),
            sounds: sounds
                .iter()
                .filter(|s| s.source != item.id)
                .cloned()
                .collect(),
        };
        if let Some(pass) = &mut pass {
            pass.record(&item.id, context.tick, &frame);
        }
        item.frame = Some(frame);
    }

    let tick = context.tick;
    let resolve_item = |world_ref: &EngineWorld, item: &mut SensorWork| -> Result<(), String> {
        let source = world_ref.get_by_handle::<Perception>(item.handle).unwrap();
        let frame = item.frame.take().unwrap();
        let previous = std::mem::take(&mut item.previous);
        let (memories, selected) = resolve(source, &previous, &frame);
        let state = PerceptionState {
            source_hash: validation::source_hash(source)?,
            sampled_tick: tick,
            frame: Some(frame),
            previous,
            memories,
            selected,
        };
        validation::pair(source, &state)?;
        item.state = Some(state);
        Ok(())
    };

    if work.len() >= PARALLEL_PERCEPTION_RESOLVE_THRESHOLD && crate::parallel::worker_count() > 1 {
        let world_ref: &EngineWorld = &*world;
        crate::parallel::try_for_each_chunk_mut(&mut work, 1, |_, chunk| {
            for item in chunk.iter_mut() {
                resolve_item(world_ref, item)?;
            }
            Ok::<(), String>(())
        })?;
    } else {
        let world_ref: &EngineWorld = &*world;
        for item in &mut work {
            resolve_item(world_ref, item)?;
        }
    }

    for item in work {
        let state = item.state.unwrap();
        if let Some(existing) = world.get_mut_by_handle::<PerceptionState>(item.handle) {
            *existing = state;
        } else {
            world.insert(&item.id, state)?;
        }
    }
    super::budgeted::commit(world, pass)?;
    world
        .resource_mut::<PerceptionSounds>()
        .unwrap()
        .pending
        .retain(|s| s.delivery_tick > context.tick);
    Ok(())
}

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    #[test]
    fn parallel_multi_sensor_perception_matches_sequential_bit_exact() {
        let mut entities = BTreeMap::new();
        for i in 0..8usize {
            entities.insert(
                format!("f6010000-0000-4000-8000-{i:012}"),
                EntityDef {
                    label: format!("Sensor {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [0.0, i as f32 * 0.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            PERCEPTION.into(),
                            json!(Perception {
                                dimension: PerceptionDimension::Xyz,
                                range: 25.0,
                                cone_cos: 0.2,
                                forward: [1.0, 0.0, 0.0],
                                memory_ticks: 16,
                                occlusion: false,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        for i in 0..24usize {
            entities.insert(
                format!("f6020000-0000-4000-8000-{i:012}"),
                EntityDef {
                    label: format!("Target {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [
                                    4.0 + (i % 6) as f32 * 2.0,
                                    (i / 6) as f32 * 0.7,
                                    0.0
                                ],
                                ..Default::default()
                            }),
                        ),
                        (PERCEPTION_TARGET.into(), json!(PerceptionTarget::default())),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "f6000000-0000-4000-8000-000000000000".into(),
            label: "Parallel perception determinism".into(),
            entities,
        };
        let build = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(crate::FeaturesPlugin).unwrap();
            b.add_plugin(PerceptionPlugin).unwrap();
            b.build(scene.clone(), 17).unwrap()
        };
        let mut run_a = build();
        let mut run_b = build();
        for tick in 0..8 {
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "multi-sensor perception mismatch at tick {tick}"
            );
        }
        let cp = run_a.checkpoint().unwrap();
        let mut restored = build();
        restored.restore(cp).unwrap();
        assert_eq!(restored.state_hash().unwrap(), run_a.state_hash().unwrap());
    }
}
