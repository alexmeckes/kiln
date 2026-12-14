use super::*;
use engine_core::{EngineWorld, TickContext};
use glam::Vec3;
use std::collections::BTreeMap;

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
    for id in world.query::<Perception>() {
        let source = world.get::<Perception>(&id).unwrap();
        validation::source(source)?;
        validation::provider(world, source)?;
        if let Some(state) = world.get::<PerceptionState>(&id) {
            validation::pair(source, state)?;
        } else {
            let state = empty_state(world, &id)?;
            world.insert(&id, state)?;
        }
    }
    super::budgeted::synchronize(world)
}
pub(super) fn empty_state(world: &EngineWorld, id: &str) -> Result<PerceptionState, String> {
    let source = world
        .get::<Perception>(id)
        .ok_or("Missing perception source")?;
    Ok(PerceptionState {
        source_hash: engine_core::canonical_hash(source)?,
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
    let ids = if has_perception {
        world.query::<Perception>()
    } else {
        Vec::new()
    };
    let mut targets = super::targets::capture_targets(world)?;
    let mut pass = super::budgeted::plan(world, &ids, targets.len())?;
    let mut updates = vec![];
    for id in ids {
        let source = world.get::<Perception>(&id).unwrap();
        let (origin, forward) = validation::frame(world.world_matrix(&id)?, source)?;
        let origin = Vec3::from_array(origin);
        let forward = Vec3::from_array(forward);
        let query = validation::provider(world, source)?;
        let mut sight = vec![];
        if pass.as_ref().is_none_or(|p| p.samples(&id)) {
            for target in &mut targets {
                if target.id == id || !target.enabled || target.groups & source.target_mask == 0 {
                    continue;
                }
                let position = Vec3::from_array(target.position()?);
                let delta = planar(position - origin, source.dimension);
                let distance = delta.length();
                let in_cone = distance <= source.range
                    && (distance < 1e-6 || delta.dot(forward) >= distance * source.cone_cos);
                let blocked = if in_cone
                    && distance > 0.0002
                    && let Some(query) = query
                {
                    query(
                        world,
                        &PerceptionRay {
                            origin: (planar(origin, source.dimension) + delta / distance * 0.0001)
                                .to_array(),
                            direction: (delta / distance).to_array(),
                            max_distance: distance - 0.0002,
                            memberships: source.memberships,
                            filter: source.filter,
                            excluded_entities: vec![id.clone(), target.id.clone()],
                        },
                    )?
                } else {
                    false
                };
                sight.push(PerceptionSightSample {
                    target: target.id.clone(),
                    position: position.to_array(),
                    blocked,
                });
            }
        }
        sight.sort_by(|a, b| a.target.cmp(&b.target));
        let frame = PerceptionFrame {
            origin: origin.to_array(),
            forward: forward.to_array(),
            sight,
            sounds: sounds.iter().filter(|s| s.source != id).cloned().collect(),
        };
        if let Some(pass) = &mut pass {
            pass.record(&id, context.tick, &frame);
        }
        let previous = world.get::<PerceptionState>(&id).unwrap().memories.clone();
        let (memories, selected) = resolve(source, &previous, &frame);
        let state = PerceptionState {
            source_hash: engine_core::canonical_hash(source)?,
            sampled_tick: context.tick,
            frame: Some(frame),
            previous,
            memories,
            selected,
        };
        validation::pair(source, &state)?;
        updates.push((id, state));
    }
    for (id, state) in updates {
        world.insert(&id, state)?;
    }
    super::budgeted::commit(world, pass)?;
    world
        .resource_mut::<PerceptionSounds>()
        .unwrap()
        .pending
        .retain(|s| s.delivery_tick > context.tick);
    Ok(())
}
