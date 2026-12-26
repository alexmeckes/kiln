use super::*;
use engine_core::{EngineWorld, EntityHandle, TickContext};
use glam::Vec3;
use std::collections::BTreeMap;

/// Minimum active sensors before resolving memories and validating states in parallel.
const PARALLEL_PERCEPTION_RESOLVE_THRESHOLD: usize = 4;
const MAX_PERCEPTION_TARGETS: usize = 128;

#[inline]
fn perception_cell_coord(value: f32, inv_cell_size: f32) -> i32 {
    libm::floorf(value * inv_cell_size).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32
}

/// Deterministic per-tick 3D spatial hash over UUID-ordered target transforms for `Xyz` sensors.
struct PerceptionSpatialGrid3d {
    inv_cell_size: f32,
    entries: Vec<(i32, i32, i32, usize)>,
}

impl PerceptionSpatialGrid3d {
    fn build(observed_positions: &[Option<[f32; 3]>], max_range: f32) -> Self {
        let cell_size = max_range.clamp(1.0, 64.0);
        let inv_cell_size = 1.0 / cell_size;
        let mut entries = Vec::with_capacity(observed_positions.len());
        for (idx, pos) in observed_positions.iter().enumerate() {
            if let Some(p) = *pos {
                entries.push((
                    perception_cell_coord(p[0], inv_cell_size),
                    perception_cell_coord(p[1], inv_cell_size),
                    perception_cell_coord(p[2], inv_cell_size),
                    idx,
                ));
            }
        }
        entries.sort_unstable();
        Self {
            inv_cell_size,
            entries,
        }
    }

    fn query_range(&self, origin: [f32; 3], range: f32, out_indices: &mut Vec<usize>) {
        out_indices.clear();
        if self.entries.is_empty() {
            return;
        }
        let pad = range * 1.0001 + 1e-4;
        let min_cx = perception_cell_coord(origin[0] - pad, self.inv_cell_size);
        let max_cx = perception_cell_coord(origin[0] + pad, self.inv_cell_size);
        let min_cy = perception_cell_coord(origin[1] - pad, self.inv_cell_size);
        let max_cy = perception_cell_coord(origin[1] + pad, self.inv_cell_size);
        let min_cz = perception_cell_coord(origin[2] - pad, self.inv_cell_size);
        let max_cz = perception_cell_coord(origin[2] + pad, self.inv_cell_size);
        let cell_count = (i64::from(max_cx) - i64::from(min_cx) + 1)
            .saturating_mul(i64::from(max_cy) - i64::from(min_cy) + 1)
            .saturating_mul(i64::from(max_cz) - i64::from(min_cz) + 1);
        if self.entries.len() <= 8 || cell_count >= self.entries.len() as i64 {
            out_indices.extend(self.entries.iter().map(|&(_, _, _, idx)| idx));
            out_indices.sort_unstable();
            return;
        }
        for cx in min_cx..=max_cx {
            for cy in min_cy..=max_cy {
                for cz in min_cz..=max_cz {
                    let key = (cx, cy, cz);
                    let start = self
                        .entries
                        .partition_point(|&(gx, gy, gz, _)| (gx, gy, gz) < key);
                    for &(gx, gy, gz, idx) in &self.entries[start..] {
                        if (gx, gy, gz) != key {
                            break;
                        }
                        out_indices.push(idx);
                    }
                }
            }
        }
        out_indices.sort_unstable();
    }
}

/// Deterministic per-tick 2D XY spatial hash over UUID-ordered target transforms for `Xy` sensors.
struct PerceptionSpatialGrid2d {
    inv_cell_size: f32,
    entries: Vec<(i32, i32, usize)>,
}

impl PerceptionSpatialGrid2d {
    fn build(observed_positions: &[Option<[f32; 3]>], max_range: f32) -> Self {
        let cell_size = max_range.clamp(1.0, 64.0);
        let inv_cell_size = 1.0 / cell_size;
        let mut entries = Vec::with_capacity(observed_positions.len());
        for (idx, pos) in observed_positions.iter().enumerate() {
            if let Some(p) = *pos {
                entries.push((
                    perception_cell_coord(p[0], inv_cell_size),
                    perception_cell_coord(p[1], inv_cell_size),
                    idx,
                ));
            }
        }
        entries.sort_unstable();
        Self {
            inv_cell_size,
            entries,
        }
    }

    fn query_range(&self, origin: [f32; 3], range: f32, out_indices: &mut Vec<usize>) {
        out_indices.clear();
        if self.entries.is_empty() {
            return;
        }
        let pad = range * 1.0001 + 1e-4;
        let min_cx = perception_cell_coord(origin[0] - pad, self.inv_cell_size);
        let max_cx = perception_cell_coord(origin[0] + pad, self.inv_cell_size);
        let min_cy = perception_cell_coord(origin[1] - pad, self.inv_cell_size);
        let max_cy = perception_cell_coord(origin[1] + pad, self.inv_cell_size);
        let cell_count = (i64::from(max_cx) - i64::from(min_cx) + 1)
            .saturating_mul(i64::from(max_cy) - i64::from(min_cy) + 1);
        if self.entries.len() <= 8 || cell_count >= self.entries.len() as i64 {
            out_indices.extend(self.entries.iter().map(|&(_, _, idx)| idx));
            out_indices.sort_unstable();
            return;
        }
        for cx in min_cx..=max_cx {
            for cy in min_cy..=max_cy {
                let key = (cx, cy);
                let start = self.entries.partition_point(|&(gx, gy, _)| (gx, gy) < key);
                for &(gx, gy, idx) in &self.entries[start..] {
                    if (gx, gy) != key {
                        break;
                    }
                    out_indices.push(idx);
                }
            }
        }
        out_indices.sort_unstable();
    }
}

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
    resolve_impl(source, previous, frame, None)
}

fn resolve_with_candidates(
    source: &Perception,
    previous: &[PerceptionMemory],
    frame: &PerceptionFrame,
    sight_candidates: Option<&[usize]>,
) -> (Vec<PerceptionMemory>, Option<String>) {
    resolve_impl(source, previous, frame, sight_candidates)
}

fn resolve_impl(
    source: &Perception,
    previous: &[PerceptionMemory],
    frame: &PerceptionFrame,
    sight_candidates: Option<&[usize]>,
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
    let mut process_sample = |sample: &PerceptionSightSample| {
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
    };
    if let Some(indices) = sight_candidates {
        for &idx in indices {
            process_sample(&frame.sight[idx]);
        }
    } else {
        for sample in &frame.sight {
            process_sample(sample);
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
#[allow(dead_code)]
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
        sight_candidates: Option<Vec<usize>>,
        frame: Option<PerceptionFrame>,
        previous: Vec<PerceptionMemory>,
        state: Option<PerceptionState>,
    }

    struct PreparedSensor {
        handle: EntityHandle,
        id: String,
        origin: [f32; 3],
        forward: [f32; 3],
        batch_query: Option<PerceptionRayBatchQuery>,
        samples_sight: bool,
        dimension: PerceptionDimension,
        range: f32,
        cone_cos: f32,
        target_mask: u32,
        memberships: u32,
        filter: u32,
    }

    let mut prepared_sensors = Vec::with_capacity(sensors.len());
    let mut has_sampled_xyz = false;
    let mut max_xyz_range = 0.0_f32;
    let mut has_sampled_xy = false;
    let mut max_xy_range = 0.0_f32;

    for (handle, id) in sensors {
        let source = world.get_by_handle::<Perception>(handle).unwrap();
        let (origin_arr, forward_arr) = validation::frame(world.world_matrix(&id)?, source)?;
        let batch_query = validation::provider_batch(world, source)?;
        let samples_sight = pass.as_ref().is_none_or(|p| p.samples(&id));
        if samples_sight {
            match source.dimension {
                PerceptionDimension::Xyz => {
                    has_sampled_xyz = true;
                    max_xyz_range = max_xyz_range.max(source.range);
                }
                PerceptionDimension::Xy => {
                    has_sampled_xy = true;
                    max_xy_range = max_xy_range.max(source.range);
                }
            }
        }
        prepared_sensors.push(PreparedSensor {
            handle,
            id,
            origin: origin_arr,
            forward: forward_arr,
            batch_query,
            samples_sight,
            dimension: source.dimension,
            range: source.range,
            cone_cos: source.cone_cos,
            target_mask: source.target_mask,
            memberships: source.memberships,
            filter: source.filter,
        });
    }

    // Lazily observe each relevant target transform once in canonical UUID order
    // (irrelevant targets remain unobserved, preserving `targets.rs` semantics).
    let mut observed_positions: Vec<Option<[f32; 3]>> = vec![None; targets.len()];
    if has_sampled_xyz || has_sampled_xy {
        for (t_idx, target) in targets.iter_mut().enumerate() {
            if !target.enabled {
                continue;
            }
            let relevant_to_any = prepared_sensors.iter().any(|s| {
                s.samples_sight && target.id != s.id && (target.groups & s.target_mask) != 0
            });
            if relevant_to_any {
                observed_positions[t_idx] = Some(target.position()?);
            }
        }
    }

    // Build deterministic per-tick spatial hash grids for sampled dimensions.
    let grid_3d =
        has_sampled_xyz.then(|| PerceptionSpatialGrid3d::build(&observed_positions, max_xyz_range));
    let grid_2d =
        has_sampled_xy.then(|| PerceptionSpatialGrid2d::build(&observed_positions, max_xy_range));

    let mut work: Vec<SensorWork> = Vec::with_capacity(prepared_sensors.len());
    let mut xy_rays: Vec<PerceptionRay> = Vec::new();
    let mut xy_slots: Vec<(usize, usize)> = Vec::new();
    let mut xy_batch: Option<PerceptionRayBatchQuery> = None;
    let mut xyz_rays: Vec<PerceptionRay> = Vec::new();
    let mut xyz_slots: Vec<(usize, usize)> = Vec::new();
    let mut xyz_batch: Option<PerceptionRayBatchQuery> = None;
    let mut query_candidates: Vec<usize> = Vec::new();

    for sensor in prepared_sensors {
        let origin = Vec3::from_array(sensor.origin);
        let forward = Vec3::from_array(sensor.forward);
        let sensor_idx = work.len();
        let mut sight = Vec::new();
        let mut sight_candidates = None;
        if sensor.samples_sight {
            sight.reserve(targets.len());
            let mut target_to_sight = [u16::MAX; MAX_PERCEPTION_TARGETS];
            for (t_idx, target) in targets.iter().enumerate() {
                if target.id == sensor.id
                    || !target.enabled
                    || target.groups & sensor.target_mask == 0
                {
                    continue;
                }
                let pos = observed_positions[t_idx].expect("relevant target observed");
                target_to_sight[t_idx] = sight.len() as u16;
                sight.push(PerceptionSightSample {
                    target: target.id.clone(),
                    position: pos,
                    blocked: false,
                });
            }
            match sensor.dimension {
                PerceptionDimension::Xyz => {
                    if let Some(grid) = &grid_3d {
                        grid.query_range(sensor.origin, sensor.range, &mut query_candidates);
                    }
                }
                PerceptionDimension::Xy => {
                    if let Some(grid) = &grid_2d {
                        grid.query_range(sensor.origin, sensor.range, &mut query_candidates);
                    }
                }
            }
            let mut local_candidates = Vec::with_capacity(query_candidates.len());
            for &t_idx in &query_candidates {
                let sight_slot = target_to_sight[t_idx];
                if sight_slot == u16::MAX {
                    continue;
                }
                let sight_idx = usize::from(sight_slot);
                local_candidates.push(sight_idx);
                if let Some(batch_fn) = sensor.batch_query {
                    let position = Vec3::from_array(sight[sight_idx].position);
                    let delta = planar(position - origin, sensor.dimension);
                    let distance = delta.length();
                    let in_cone = distance <= sensor.range
                        && (distance < 1e-6 || delta.dot(forward) >= distance * sensor.cone_cos);
                    if in_cone && distance > 0.0002 {
                        let ray = PerceptionRay {
                            origin: (planar(origin, sensor.dimension) + delta / distance * 0.0001)
                                .to_array(),
                            direction: (delta / distance).to_array(),
                            max_distance: distance - 0.0002,
                            memberships: sensor.memberships,
                            filter: sensor.filter,
                            excluded_entities: vec![sensor.id.clone(), targets[t_idx].id.clone()],
                        };
                        match sensor.dimension {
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
                }
            }
            sight_candidates = Some(local_candidates);
        }
        let previous = world
            .get_by_handle::<PerceptionState>(sensor.handle)
            .unwrap()
            .memories
            .clone();
        work.push(SensorWork {
            handle: sensor.handle,
            id: sensor.id,
            origin: sensor.origin,
            forward: sensor.forward,
            sight,
            sight_candidates,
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
            item.sight_candidates = None;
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
        let (memories, selected) =
            resolve_with_candidates(source, &previous, &frame, item.sight_candidates.as_deref());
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

pub(crate) fn is_active(world: &EngineWorld, _context: &TickContext) -> bool {
    world.has_component_type::<Perception>()
        || world.has_component_type::<PerceptionState>()
        || world.has_component_type::<PerceptionTarget>()
        || super::budgeted::inspect_perception_budget(world).is_some()
        || world
            .resource::<PerceptionSounds>()
            .is_some_and(|s| !s.pending.is_empty())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let has_perception = world.has_component_type::<Perception>();
    let has_any_component = has_perception
        || world.has_component_type::<PerceptionState>()
        || world.has_component_type::<PerceptionTarget>();
    let has_budget = world.is_resource_registered::<super::budgeted::Schedule>();
    let sounds_pending_empty = world
        .resource::<PerceptionSounds>()?
        .is_some_and(|s| s.pending.is_empty());
    if !has_any_component && !has_budget && sounds_pending_empty {
        return Ok(());
    }

    validation::capacities_read(world)?;
    let mut sensors: Vec<(EntityHandle, String)> = Vec::new();
    let mut state_meta: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let mut initial_memories: BTreeMap<EntityHandle, Vec<PerceptionMemory>> = BTreeMap::new();
    if has_perception {
        for (handle, source) in world.iter_handles::<Perception>()? {
            validation::source(source)?;
            validation::provider_read(world, source)?;
            let id = world.entity_id(handle)?.unwrap().to_owned();
            if let Some(state) = world.get_by_handle::<PerceptionState>(handle)? {
                validation::pair(source, state)?;
                state_meta.insert(
                    id.clone(),
                    (state.source_hash.clone(), state.frame.is_none()),
                );
                initial_memories.insert(handle, state.memories.clone());
            } else {
                let hash = validation::source_hash(source)?;
                state_meta.insert(id.clone(), (hash, true));
                initial_memories.insert(handle, Vec::new());
            }
            sensors.push((handle, id));
        }
    }
    let ids_only: Vec<String> = sensors.iter().map(|(_, id)| id.clone()).collect();

    let mut budgeted_schedule = if let Some((schedule, reset_owners)) =
        super::budgeted::synchronize_read(world, &ids_only, &state_meta)?
    {
        for owner_id in reset_owners {
            if let Some(handle) = world.entity_handle(&owner_id)? {
                initial_memories.insert(handle, Vec::new());
            }
        }
        Some(schedule)
    } else {
        None
    };

    let (sounds, has_expired_sounds) = {
        let pending = world
            .resource::<PerceptionSounds>()?
            .ok_or("Missing perception queue")?;
        validation::sounds(pending)?;
        let delivered: Vec<_> = pending
            .pending
            .iter()
            .filter(|s| s.delivery_tick <= context.tick)
            .cloned()
            .collect();
        let has_expired = !delivered.is_empty();
        (delivered, has_expired)
    };

    let mut targets = super::targets::capture_targets_read(world)?;
    let mut pass = budgeted_schedule
        .as_ref()
        .map(|schedule| {
            super::budgeted::plan_from_schedule(world, schedule, &ids_only, targets.len())
        })
        .transpose()?;

    struct SensorWorkParallel {
        handle: EntityHandle,
        id: String,
        source: Perception,
        origin: [f32; 3],
        forward: [f32; 3],
        sight: Vec<PerceptionSightSample>,
        sight_candidates: Option<Vec<usize>>,
        frame: Option<PerceptionFrame>,
        previous: Vec<PerceptionMemory>,
        state: Option<PerceptionState>,
    }

    struct PreparedSensorParallel {
        handle: EntityHandle,
        id: String,
        source: Perception,
        origin: [f32; 3],
        forward: [f32; 3],
        batch_query: Option<PerceptionRayBatchQuery>,
        samples_sight: bool,
    }

    let mut prepared_sensors = Vec::with_capacity(sensors.len());
    let mut has_sampled_xyz = false;
    let mut max_xyz_range = 0.0_f32;
    let mut has_sampled_xy = false;
    let mut max_xy_range = 0.0_f32;

    for (handle, id) in sensors {
        let source = world.get_by_handle::<Perception>(handle)?.unwrap().clone();
        let (origin_arr, forward_arr) = validation::frame(world.world_matrix(&id)?, &source)?;
        let batch_query = validation::provider_batch_read(world, &source)?;
        let samples_sight = pass.as_ref().is_none_or(|p| p.samples(&id));
        if samples_sight {
            match source.dimension {
                PerceptionDimension::Xyz => {
                    has_sampled_xyz = true;
                    max_xyz_range = max_xyz_range.max(source.range);
                }
                PerceptionDimension::Xy => {
                    has_sampled_xy = true;
                    max_xy_range = max_xy_range.max(source.range);
                }
            }
        }
        prepared_sensors.push(PreparedSensorParallel {
            handle,
            id,
            source,
            origin: origin_arr,
            forward: forward_arr,
            batch_query,
            samples_sight,
        });
    }

    let mut observed_positions: Vec<Option<[f32; 3]>> = vec![None; targets.len()];
    if has_sampled_xyz || has_sampled_xy {
        for (t_idx, target) in targets.iter_mut().enumerate() {
            if !target.enabled {
                continue;
            }
            let relevant_to_any = prepared_sensors.iter().any(|s| {
                s.samples_sight && target.id != s.id && (target.groups & s.source.target_mask) != 0
            });
            if relevant_to_any {
                observed_positions[t_idx] = Some(target.position()?);
            }
        }
    }

    let grid_3d =
        has_sampled_xyz.then(|| PerceptionSpatialGrid3d::build(&observed_positions, max_xyz_range));
    let grid_2d =
        has_sampled_xy.then(|| PerceptionSpatialGrid2d::build(&observed_positions, max_xy_range));

    let mut work: Vec<SensorWorkParallel> = Vec::with_capacity(prepared_sensors.len());
    let mut xy_rays: Vec<PerceptionRay> = Vec::new();
    let mut xy_slots: Vec<(usize, usize)> = Vec::new();
    let mut xy_batch: Option<PerceptionRayBatchQuery> = None;
    let mut xyz_rays: Vec<PerceptionRay> = Vec::new();
    let mut xyz_slots: Vec<(usize, usize)> = Vec::new();
    let mut xyz_batch: Option<PerceptionRayBatchQuery> = None;
    let mut query_candidates: Vec<usize> = Vec::new();

    for sensor in prepared_sensors {
        let origin = Vec3::from_array(sensor.origin);
        let forward = Vec3::from_array(sensor.forward);
        let sensor_idx = work.len();
        let mut sight = Vec::new();
        let mut sight_candidates = None;
        if sensor.samples_sight {
            sight.reserve(targets.len());
            let mut target_to_sight = [u16::MAX; MAX_PERCEPTION_TARGETS];
            for (t_idx, target) in targets.iter().enumerate() {
                if target.id == sensor.id
                    || !target.enabled
                    || target.groups & sensor.source.target_mask == 0
                {
                    continue;
                }
                let pos = observed_positions[t_idx].expect("relevant target observed");
                target_to_sight[t_idx] = sight.len() as u16;
                sight.push(PerceptionSightSample {
                    target: target.id.clone(),
                    position: pos,
                    blocked: false,
                });
            }
            match sensor.source.dimension {
                PerceptionDimension::Xyz => {
                    if let Some(grid) = &grid_3d {
                        grid.query_range(sensor.origin, sensor.source.range, &mut query_candidates);
                    }
                }
                PerceptionDimension::Xy => {
                    if let Some(grid) = &grid_2d {
                        grid.query_range(sensor.origin, sensor.source.range, &mut query_candidates);
                    }
                }
            }
            let mut local_candidates = Vec::with_capacity(query_candidates.len());
            for &t_idx in &query_candidates {
                let sight_slot = target_to_sight[t_idx];
                if sight_slot == u16::MAX {
                    continue;
                }
                let sight_idx = usize::from(sight_slot);
                local_candidates.push(sight_idx);
                if let Some(batch_fn) = sensor.batch_query {
                    let position = Vec3::from_array(sight[sight_idx].position);
                    let delta = planar(position - origin, sensor.source.dimension);
                    let distance = delta.length();
                    let in_cone = distance <= sensor.source.range
                        && (distance < 1e-6
                            || delta.dot(forward) >= distance * sensor.source.cone_cos);
                    if in_cone && distance > 0.0002 {
                        let ray = PerceptionRay {
                            origin: (planar(origin, sensor.source.dimension)
                                + delta / distance * 0.0001)
                                .to_array(),
                            direction: (delta / distance).to_array(),
                            max_distance: distance - 0.0002,
                            memberships: sensor.source.memberships,
                            filter: sensor.source.filter,
                            excluded_entities: vec![sensor.id.clone(), targets[t_idx].id.clone()],
                        };
                        match sensor.source.dimension {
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
                }
            }
            sight_candidates = Some(local_candidates);
        }
        let previous = initial_memories.remove(&sensor.handle).unwrap_or_default();
        work.push(SensorWorkParallel {
            handle: sensor.handle,
            id: sensor.id,
            source: sensor.source,
            origin: sensor.origin,
            forward: sensor.forward,
            sight,
            sight_candidates,
            frame: None,
            previous,
            state: None,
        });
    }

    if let Some(batch_fn) = xy_batch
        && !xy_rays.is_empty()
    {
        let blocked =
            world.query_with_read("engine.physics2d.state@1", |w| batch_fn(w, &xy_rays))?;
        for (&(sensor_idx, sight_idx), is_blocked) in xy_slots.iter().zip(blocked) {
            work[sensor_idx].sight[sight_idx].blocked = is_blocked;
        }
    }
    if let Some(batch_fn) = xyz_batch
        && !xyz_rays.is_empty()
    {
        let blocked =
            world.query_with_read("engine.physics.state@1", |w| batch_fn(w, &xyz_rays))?;
        for (&(sensor_idx, sight_idx), is_blocked) in xyz_slots.iter().zip(blocked) {
            work[sensor_idx].sight[sight_idx].blocked = is_blocked;
        }
    }

    for item in &mut work {
        if item.sight.windows(2).any(|w| w[0].target > w[1].target) {
            item.sight.sort_by(|a, b| a.target.cmp(&b.target));
            item.sight_candidates = None;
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
    let resolve_item = |item: &mut SensorWorkParallel| -> Result<(), String> {
        let frame = item.frame.take().unwrap();
        let previous = std::mem::take(&mut item.previous);
        let (memories, selected) = resolve_with_candidates(
            &item.source,
            &previous,
            &frame,
            item.sight_candidates.as_deref(),
        );
        let state = PerceptionState {
            source_hash: validation::source_hash(&item.source)?,
            sampled_tick: tick,
            frame: Some(frame),
            previous,
            memories,
            selected,
        };
        validation::pair(&item.source, &state)?;
        item.state = Some(state);
        Ok(())
    };

    if work.len() >= PARALLEL_PERCEPTION_RESOLVE_THRESHOLD && crate::parallel::worker_count() > 1 {
        crate::parallel::try_for_each_chunk_mut(&mut work, 1, |_, chunk| {
            for item in chunk.iter_mut() {
                resolve_item(item)?;
            }
            Ok::<(), String>(())
        })?;
    } else {
        for item in &mut work {
            resolve_item(item)?;
        }
    }

    for item in work {
        let state = item.state.unwrap();
        out.set_by_handle(item.handle, state)?;
    }
    if let (Some(mut schedule), Some(pass)) = (budgeted_schedule.take(), pass) {
        super::budgeted::apply_pass(&mut schedule, pass)?;
        out.set_resource(schedule)?;
    }
    if has_expired_sounds {
        let mut next_sounds = world
            .resource::<PerceptionSounds>()?
            .ok_or("Missing perception queue")?
            .clone();
        next_sounds
            .pending
            .retain(|s| s.delivery_tick > context.tick);
        out.set_resource(next_sounds)?;
    }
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

    #[test]
    fn spatial_hash_perception_matches_bruteforce_all_pairs_bit_exact() {
        let mut observed_positions: Vec<Option<[f32; 3]>> = Vec::with_capacity(96);
        let mut sight_samples: Vec<PerceptionSightSample> = Vec::with_capacity(96);
        for i in 0..96usize {
            let enabled = i % 11 != 0;
            let pos = [
                (i % 12) as f32 * 4.5 - 25.0,
                ((i / 12) % 4) as f32 * 3.0 - 4.5,
                (i / 48) as f32 * 18.0 - 9.0,
            ];
            if enabled {
                observed_positions.push(Some(pos));
                sight_samples.push(PerceptionSightSample {
                    target: format!("f7010000-0000-4000-8000-{i:012x}"),
                    position: pos,
                    blocked: i % 9 == 0,
                });
            } else {
                observed_positions.push(None);
            }
        }
        let grid_3d = PerceptionSpatialGrid3d::build(&observed_positions, 15.0);
        let grid_2d = PerceptionSpatialGrid2d::build(&observed_positions, 15.0);

        let mut target_to_sight = [u16::MAX; MAX_PERCEPTION_TARGETS];
        let mut s_idx = 0u16;
        for (t_idx, pos) in observed_positions.iter().enumerate() {
            if pos.is_some() {
                target_to_sight[t_idx] = s_idx;
                s_idx += 1;
            }
        }

        let mut cand_targets = Vec::new();
        for &(dim, forward) in &[
            (PerceptionDimension::Xyz, [1.0, 0.0, 0.0]),
            (PerceptionDimension::Xy, [0.0, 1.0, 0.0]),
        ] {
            for &range in &[2.5_f32, 9.0, 15.0, 80.0] {
                for &origin in &[[0.0_f32, 0.0, 0.0], [-12.0, 2.0, 8.5], [18.0, -3.0, -7.0]] {
                    let source = Perception {
                        dimension: dim,
                        range,
                        cone_cos: 0.1,
                        forward,
                        memory_ticks: 16,
                        occlusion: false,
                        ..Default::default()
                    };
                    let frame = PerceptionFrame {
                        origin,
                        forward,
                        sight: sight_samples.clone(),
                        sounds: Vec::new(),
                    };
                    match dim {
                        PerceptionDimension::Xyz => {
                            grid_3d.query_range(origin, range, &mut cand_targets);
                        }
                        PerceptionDimension::Xy => {
                            grid_2d.query_range(origin, range, &mut cand_targets);
                        }
                    }
                    let sight_candidates: Vec<usize> = cand_targets
                        .iter()
                        .filter_map(|&t| {
                            let slot = target_to_sight[t];
                            (slot != u16::MAX).then_some(usize::from(slot))
                        })
                        .collect();
                    let expected = resolve(&source, &[], &frame);
                    let actual =
                        resolve_with_candidates(&source, &[], &frame, Some(&sight_candidates));
                    assert_eq!(
                        actual, expected,
                        "spatial hash perception resolve mismatch dim={dim:?} range={range} origin={origin:?}"
                    );
                }
            }
        }
    }
}
