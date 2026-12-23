use super::*;
use engine_core::EngineWorld;
use glam::{Mat4, Vec3};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrailInspection {
    pub emitter: String,
    pub source_hash: String,
    pub generation: u32,
    pub admitted_tick: u64,
    pub sample_target: Option<String>,
    pub texture: Option<String>,
    pub playing: bool,
    pub emitting: bool,
    pub break_pending: bool,
    pub live_points: u32,
    /// Retained connected groups, including single points with no triangles.
    pub live_strips: u32,
    pub elapsed_ticks: u64,
    pub emission_ticks: u64,
    pub sample_attempts: u64,
    pub recorded: u64,
    pub skipped: u64,
    pub expired: u64,
    pub trimmed: u64,
}
pub fn inspect_trails(world: &EngineWorld) -> Result<Vec<TrailInspection>, String> {
    validate_world(world)?;
    if !world.has_component_type::<TrailState>() {
        return Ok(Vec::new());
    }
    Ok(world
        .iter::<TrailState>()
        .map(|(id, state)| {
            let source = world.get::<TrailEmitter>(id).unwrap();
            let live_strips = u32::from(!state.points.is_empty())
                + state
                    .points
                    .windows(2)
                    .filter(|pair| pair[0].strip_serial != pair[1].strip_serial)
                    .count() as u32;
            TrailInspection {
                source_hash: state.source_hash.clone(),
                generation: state.generation,
                admitted_tick: state.admitted_tick,
                sample_target: source.sample_target.clone(),
                texture: source.texture.clone(),
                live_strips,
                emitter: id.to_owned(),
                playing: state.playing,
                emitting: state.emitting,
                break_pending: state.break_pending,
                live_points: state.points.len() as u32,
                elapsed_ticks: state.elapsed_ticks,
                emission_ticks: state.emission_ticks,
                sample_attempts: state.sample_attempts,
                recorded: state.recorded,
                skipped: state.skipped,
                expired: state.expired,
                trimmed: state.trimmed,
            }
        })
        .collect())
}
/// Include dormant dependencies; visibility and current point count do not own assets.
pub fn trail_texture_ids(world: &EngineWorld) -> Vec<String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Vec::new();
    }
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    if world.has_component_type::<TrailEmitter>() {
        for (_, emitter) in world.iter::<TrailEmitter>() {
            if let Some(texture) = &emitter.texture {
                ids.insert(texture.as_str());
            }
        }
    }
    if world.has_component_type::<crate::ParticleEmitter>() {
        for (_, emitter) in world.iter::<crate::ParticleEmitter>() {
            if let Some(texture) = emitter.trail.as_ref().and_then(|s| s.texture.as_ref()) {
                ids.insert(texture.as_str());
            }
        }
    }
    ids.into_iter().map(str::to_owned).collect()
}
pub(super) fn position(
    source: &TrailEmitter,
    point: &TrailPoint,
    owner: Mat4,
) -> Result<Vec3, String> {
    let position = Vec3::from_array(point.position);
    let position = match source.space {
        TrailSpace::World => position,
        TrailSpace::Local => owner.transform_point3(position),
    };
    if !validation::bounded(&position.to_array(), 10000000.) {
        return Err("Trail position exceeds finite presentation bounds".into());
    }
    Ok(position)
}
pub(crate) const PARALLEL_TRAIL_EXTRACT_THRESHOLD: usize = 1_024;

#[inline]
pub(crate) fn write_string_slot(slot: &mut String, value: &str) {
    slot.clear();
    slot.push_str(value);
}

#[inline]
pub(crate) fn write_opt_string_slot(slot: &mut Option<String>, value: Option<&str>) {
    match (slot, value) {
        (Some(existing), Some(src)) => {
            existing.clear();
            existing.push_str(src);
        }
        (slot @ None, Some(src)) => *slot = Some(src.to_owned()),
        (slot, None) => *slot = None,
    }
}

/// Cursor writing `TrailRenderStrip`s in place into a caller-owned `Vec`,
/// reusing outer capacity as well as inner `emitter`, `texture`, and `points` buffers.
pub(crate) struct TrailStripCursor<'a> {
    pub(crate) out: &'a mut Vec<TrailRenderStrip>,
    pub(crate) written: usize,
}

impl<'a> TrailStripCursor<'a> {
    #[inline]
    pub(crate) fn new(out: &'a mut Vec<TrailRenderStrip>) -> Self {
        Self { out, written: 0 }
    }

    #[inline]
    pub(crate) fn next_slot_mut(&mut self) -> &mut TrailRenderStrip {
        if self.written == self.out.len() {
            self.out.push(TrailRenderStrip {
                emitter: String::new(),
                strip_serial: 0,
                particle_serial: None,
                dimension: TrailDimension::Billboard,
                texture: None,
                soft_distance: 0.0,
                blend: ParticleBlend::Alpha,
                layer: 0,
                points: Vec::new(),
            });
        }
        let slot = &mut self.out[self.written];
        slot.points.clear();
        slot
    }

    #[inline]
    pub(crate) fn commit_slot(&mut self) {
        self.written += 1;
    }

    #[inline]
    pub(crate) fn append_batches(&mut self, batches: Vec<Vec<TrailRenderStrip>>) {
        let added: usize = batches.iter().map(Vec::len).sum();
        self.out.truncate(self.written);
        self.out.reserve(added);
        for batch in batches {
            self.out.extend(batch);
        }
        self.written = self.out.len();
    }

    #[inline]
    pub(crate) fn finish(self) {
        self.out.truncate(self.written);
    }
}

struct StandaloneTrailJob<'a> {
    id: &'a str,
    source: &'a TrailEmitter,
    state: &'a TrailState,
    owner: Mat4,
    strips: Vec<TrailRenderStrip>,
}

fn extract_standalone_emitter_into(
    id: &str,
    source: &TrailEmitter,
    state: &TrailState,
    owner: Mat4,
    cursor: &mut TrailStripCursor<'_>,
) -> Result<(), String> {
    let mut point_cursor = 0;
    while point_cursor < state.points.len() {
        let strip_serial = state.points[point_cursor].strip_serial;
        let slot = cursor.next_slot_mut();
        let mut length = 0.;
        while point_cursor < state.points.len()
            && state.points[point_cursor].strip_serial == strip_serial
        {
            let point = &state.points[point_cursor];
            point_cursor += 1;
            let world_position = position(source, point, owner)?;
            if let Some(last) = slot.points.last() {
                let distance = world_position.distance(Vec3::from_array(last.position));
                if distance == 0. {
                    continue;
                }
                length += distance;
            }
            let phase = (state.elapsed_ticks - point.born_elapsed_tick) as f32
                / source.lifetime_ticks as f32;
            slot.points.push(TrailRenderPoint {
                serial: point.serial,
                position: world_position.to_array(),
                width: width_at(&source.width, phase),
                color: color_at(&source.color, phase),
                u: length,
            });
        }
        if slot.points.len() < 2 {
            continue;
        }
        for point in &mut slot.points {
            point.u /= length;
        }
        write_string_slot(&mut slot.emitter, id);
        slot.strip_serial = strip_serial;
        slot.particle_serial = None;
        slot.dimension = source.dimension;
        write_opt_string_slot(&mut slot.texture, source.texture.as_deref());
        slot.soft_distance = source.soft_distance;
        slot.blend = source.blend;
        slot.layer = source.layer;
        cursor.commit_slot();
    }
    Ok(())
}

fn extract_trails_impl(
    world: &EngineWorld,
    out: &mut Vec<TrailRenderStrip>,
    allow_parallel: bool,
) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<TrailState>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        out.clear();
        return Ok(());
    }
    if let Err(err) = validate_world(world) {
        out.clear();
        return Err(err);
    }
    let mut cursor = TrailStripCursor::new(out);
    let outcome: Result<(), String> = (|| {
        if world.has_component_type::<TrailEmitter>() {
            let mut jobs: Vec<StandaloneTrailJob<'_>> = Vec::new();
            let mut total_points = 0usize;
            for (id, source) in world.iter::<TrailEmitter>() {
                let Some(state) = world.get::<TrailState>(id) else {
                    continue;
                };
                let owner = world.world_matrix(id)?;
                if state.points.is_empty() {
                    continue;
                }
                total_points += state.points.len();
                jobs.push(StandaloneTrailJob {
                    id,
                    source,
                    state,
                    owner,
                    strips: Vec::new(),
                });
            }
            if allow_parallel
                && total_points >= PARALLEL_TRAIL_EXTRACT_THRESHOLD
                && jobs.len() > 1
                && crate::parallel::worker_count() > 1
            {
                crate::parallel::try_for_each_chunk_mut(&mut jobs, 1, |_, batch| {
                    for job in batch.iter_mut() {
                        let mut local = TrailStripCursor::new(&mut job.strips);
                        extract_standalone_emitter_into(
                            job.id, job.source, job.state, job.owner, &mut local,
                        )?;
                        local.finish();
                    }
                    Ok::<(), String>(())
                })?;
                let batches = jobs.into_iter().map(|job| job.strips).collect();
                cursor.append_batches(batches);
            } else {
                for job in &jobs {
                    extract_standalone_emitter_into(
                        job.id,
                        job.source,
                        job.state,
                        job.owner,
                        &mut cursor,
                    )?;
                }
            }
        }
        if world.has_component_type::<crate::ParticleEmitter>() {
            crate::particles::attached_trails::extract_into(world, &mut cursor, allow_parallel)?;
        }
        Ok(())
    })();
    if let Err(err) = outcome {
        cursor.out.clear();
        return Err(err);
    }
    cursor.finish();
    Ok(())
}

/// Immutable, camera-independent projection writing directly into a caller-owned `out` buffer
/// in stable emitter/strip/point order while reusing `out`'s allocation across frames.
pub fn extract_trails_into(
    world: &EngineWorld,
    out: &mut Vec<TrailRenderStrip>,
) -> Result<(), String> {
    extract_trails_impl(world, out, true)
}

/// Immutable, camera-independent projection in stable emitter/strip/point order.
pub fn extract_trails(world: &EngineWorld) -> Result<Vec<TrailRenderStrip>, String> {
    let mut output = Vec::new();
    extract_trails_into(world, &mut output)?;
    Ok(output)
}
pub(crate) fn width_at(keys: &[TrailWidthKey], phase: f32) -> f32 {
    let next = keys
        .iter()
        .position(|key| key.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    a.value + (b.value - a.value) * blend
}
pub(crate) fn color_at(keys: &[TrailColorKey], phase: f32) -> [f32; 4] {
    let next = keys
        .iter()
        .position(|key| key.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    std::array::from_fn(|i| a.value[i] + (b.value[i] - a.value[i]) * blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PARTICLE_EMITTER, ParticleEmitter, ParticleSpace, ParticleTrail};
    use engine_core::{
        Engine, EngineBuilder, InputState, SystemDescriptor, TickContext, Transform,
    };
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    #[derive(Clone, Serialize, Deserialize)]
    struct TestTrailMotion {
        emitters: Vec<(String, String)>,
        break_tick: Option<u64>,
    }

    fn drive_test_trails(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        let motion = world
            .resource::<TestTrailMotion>()
            .ok_or("Test trail motion resource missing")?
            .clone();
        let tick = world.tick() + 1;
        let t = tick as f32;
        for (i, (emitter_id, target_id)) in motion.emitters.iter().enumerate() {
            if let Some(mut transform) = world.get::<Transform>(target_id).cloned() {
                transform.translation = [
                    i as f32 * 2.0 + t * 0.25,
                    0.5 + (t * 0.1 + i as f32).sin() * 0.5,
                    t * 0.15,
                ];
                world.insert(target_id, transform)?;
            }
            if motion.break_tick == Some(tick) {
                break_trail(world, emitter_id)?;
            }
        }
        Ok(())
    }

    fn build_trail_engine(
        standalone_count: usize,
        standalone_capacity: u32,
        attached_count: usize,
        attached_histories: u32,
        attached_points_per_trail: u32,
        warmup_ticks: u32,
        break_tick: Option<u64>,
    ) -> Engine {
        let mut entities = BTreeMap::new();
        let mut motion_targets = Vec::with_capacity(standalone_count);

        for i in 0..standalone_count {
            let id = format!("00000000-0000-4000-8000-0000000001{:02x}", i + 1);
            let is_local = i % 2 == 1;
            let target_id = if is_local {
                let tid = format!("00000000-0000-4000-8000-0000000003{:02x}", i + 1);
                let mut target_components = BTreeMap::new();
                target_components.insert(
                    engine_model::TRANSFORM.into(),
                    serde_json::to_value(&Transform {
                        translation: [i as f32 * 2.0, 0.5, 0.0],
                        rotation: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    })
                    .unwrap(),
                );
                entities.insert(
                    tid.clone(),
                    EntityDef {
                        label: format!("trail_target_{i}"),
                        parent: None,
                        components: target_components,
                    },
                );
                tid
            } else {
                id.clone()
            };
            let emitter = TrailEmitter {
                capacity: standalone_capacity,
                autoplay: true,
                lifetime_ticks: 240,
                min_distance: 0.05,
                break_distance: 100.0,
                sample_target: is_local.then(|| target_id.clone()),
                space: if is_local {
                    TrailSpace::Local
                } else {
                    TrailSpace::World
                },
                dimension: if i % 3 == 0 {
                    TrailDimension::Xy
                } else {
                    TrailDimension::Billboard
                },
                texture: (i % 2 == 0).then(|| format!("{:064x}", i + 1)),
                ..Default::default()
            };
            let mut components = BTreeMap::new();
            components.insert(
                engine_model::TRANSFORM.into(),
                serde_json::to_value(&Transform {
                    translation: [i as f32 * 2.0, 0.5, 0.0],
                    rotation: if is_local {
                        [0.0, 0.38268343, 0.0, 0.9238795]
                    } else {
                        [0.0, 0.0, 0.0, 1.0]
                    },
                    scale: [1.0, 1.0, 1.0],
                })
                .unwrap(),
            );
            components.insert(
                TRAIL_EMITTER.into(),
                serde_json::to_value(&emitter).unwrap(),
            );
            entities.insert(
                id.clone(),
                EntityDef {
                    label: format!("trail_{i}"),
                    parent: None,
                    components,
                },
            );
            motion_targets.push((id, target_id));
        }

        for i in 0..attached_count {
            let id = format!("00000000-0000-4000-8000-0000000002{:02x}", i + 1);
            let emitter = ParticleEmitter {
                capacity: attached_histories,
                seed: 500 + i as u32,
                autoplay: true,
                burst: attached_histories,
                rate_per_second: 0,
                lifetime_ticks: [240, 260],
                space: if i % 2 == 0 {
                    ParticleSpace::World
                } else {
                    ParticleSpace::Local
                },
                acceleration: [0.5, -1.5, 0.25],
                trail: Some(ParticleTrail {
                    capacity: attached_histories,
                    points_per_trail: attached_points_per_trail,
                    lifetime_ticks: 200,
                    retain_after_death: true,
                    break_distance: 50.0,
                    texture: (i % 2 == 1).then(|| format!("{:064x}", 100 + i)),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut components = BTreeMap::new();
            components.insert(
                engine_model::TRANSFORM.into(),
                serde_json::to_value(&Transform {
                    translation: [-4.0 - i as f32 * 2.0, 1.0, 2.0],
                    rotation: [0.0, 0.38268343, 0.0, 0.9238795],
                    scale: [1.0, 1.0, 1.0],
                })
                .unwrap(),
            );
            components.insert(
                PARTICLE_EMITTER.into(),
                serde_json::to_value(&emitter).unwrap(),
            );
            entities.insert(
                id,
                EntityDef {
                    label: format!("particle_trail_{i}"),
                    parent: None,
                    components,
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000000".into(),
            label: "Trail Extract Test".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::ParticlesPlugin).unwrap();
        builder
            .register_resource(
                "test.trail_motion@1",
                TestTrailMotion {
                    emitters: motion_targets,
                    break_tick,
                },
                |_| Ok(()),
            )
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.trail_motion_driver@1")
                    .before("features.trails")
                    .writes(engine_model::TRANSFORM)
                    .writes(TRAIL_STATE),
                drive_test_trails,
            )
            .unwrap();
        let mut engine = builder.build(scene, 0).unwrap();

        for _ in 0..warmup_ticks {
            engine.step(InputState::default()).unwrap();
        }
        engine
    }

    fn assert_strips_bit_exact(a: &[TrailRenderStrip], b: &[TrailRenderStrip]) {
        assert_eq!(a.len(), b.len());
        for (i, (lhs, rhs)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(lhs.emitter, rhs.emitter, "emitter mismatch at {i}");
            assert_eq!(
                lhs.strip_serial, rhs.strip_serial,
                "strip_serial mismatch at {i}"
            );
            assert_eq!(
                lhs.particle_serial, rhs.particle_serial,
                "particle_serial mismatch at {i}"
            );
            assert_eq!(lhs.dimension, rhs.dimension, "dimension mismatch at {i}");
            assert_eq!(lhs.texture, rhs.texture, "texture mismatch at {i}");
            assert_eq!(
                lhs.soft_distance.to_bits(),
                rhs.soft_distance.to_bits(),
                "soft_distance bits mismatch at {i}"
            );
            assert_eq!(lhs.blend, rhs.blend, "blend mismatch at {i}");
            assert_eq!(lhs.layer, rhs.layer, "layer mismatch at {i}");
            assert_eq!(
                lhs.points.len(),
                rhs.points.len(),
                "points len mismatch at {i}"
            );
            for (j, (lp, rp)) in lhs.points.iter().zip(rhs.points.iter()).enumerate() {
                assert_eq!(lp.serial, rp.serial, "serial mismatch at {i}:{j}");
                assert_eq!(
                    lp.position.map(f32::to_bits),
                    rp.position.map(f32::to_bits),
                    "position bits mismatch at {i}:{j}"
                );
                assert_eq!(
                    lp.width.to_bits(),
                    rp.width.to_bits(),
                    "width bits mismatch at {i}:{j}"
                );
                assert_eq!(
                    lp.color.map(f32::to_bits),
                    rp.color.map(f32::to_bits),
                    "color bits mismatch at {i}:{j}"
                );
                assert_eq!(lp.u.to_bits(), rp.u.to_bits(), "u bits mismatch at {i}:{j}");
            }
        }
    }

    #[test]
    fn parallel_trail_extraction_matches_sequential_bit_exact() {
        // 12 * 100 = 1,200 standalone points + 4 * 32 * 16 = 2,048 attached points (3,248 <= 4,096)
        let engine = build_trail_engine(12, 100, 4, 32, 16, 95, Some(48));
        let world = engine.world();

        let mut seq = Vec::new();
        extract_trails_impl(world, &mut seq, false).unwrap();

        let standalone_points: usize = seq
            .iter()
            .filter(|s| s.particle_serial.is_none())
            .map(|s| s.points.len())
            .sum();
        let attached_points: usize = seq
            .iter()
            .filter(|s| s.particle_serial.is_some())
            .map(|s| s.points.len())
            .sum();
        assert!(
            standalone_points >= PARALLEL_TRAIL_EXTRACT_THRESHOLD,
            "expected >= {PARALLEL_TRAIL_EXTRACT_THRESHOLD} standalone points, got {standalone_points}"
        );
        assert!(
            attached_points >= PARALLEL_TRAIL_EXTRACT_THRESHOLD,
            "expected >= {PARALLEL_TRAIL_EXTRACT_THRESHOLD} attached points, got {attached_points}"
        );

        let mut par = Vec::new();
        extract_trails_impl(world, &mut par, true).unwrap();
        assert_strips_bit_exact(&seq, &par);

        let direct = extract_trails(world).unwrap();
        assert_strips_bit_exact(&seq, &direct);

        let mut into_buf = Vec::new();
        extract_trails_into(world, &mut into_buf).unwrap();
        assert_strips_bit_exact(&seq, &into_buf);
    }

    #[test]
    fn extract_trails_into_zero_realloc_steady_state() {
        // Part A: Parallel threshold (>= 1,024 standalone + >= 1,024 attached points)
        let mut par_engine = build_trail_engine(12, 100, 4, 32, 16, 105, Some(50));
        let mut par_out = Vec::new();
        extract_trails_into(par_engine.world(), &mut par_out).unwrap();
        let par_ptr = par_out.as_ptr();
        let par_cap = par_out.capacity();
        assert!(!par_out.is_empty());

        for _ in 0..5 {
            par_engine.step(InputState::default()).unwrap();
            extract_trails_into(par_engine.world(), &mut par_out).unwrap();
            assert_eq!(par_out.as_ptr(), par_ptr);
            assert_eq!(par_out.capacity(), par_cap);
            let fresh = extract_trails(par_engine.world()).unwrap();
            assert_strips_bit_exact(&fresh, &par_out);
        }

        // Part B: Sequential steady state (verifies outer Vec AND inner String/points slot reuse)
        let mut seq_engine = build_trail_engine(2, 24, 1, 8, 8, 30, None);
        let mut seq_out = Vec::new();
        extract_trails_into(seq_engine.world(), &mut seq_out).unwrap();
        assert!(!seq_out.is_empty());

        let seq_ptr = seq_out.as_ptr();
        let seq_cap = seq_out.capacity();
        let strip0_emitter_ptr = seq_out[0].emitter.as_ptr();
        let strip0_emitter_cap = seq_out[0].emitter.capacity();
        let strip0_points_ptr = seq_out[0].points.as_ptr();
        let strip0_points_cap = seq_out[0].points.capacity();

        for _ in 0..5 {
            seq_engine.step(InputState::default()).unwrap();
            extract_trails_into(seq_engine.world(), &mut seq_out).unwrap();
            assert_eq!(seq_out.as_ptr(), seq_ptr);
            assert_eq!(seq_out.capacity(), seq_cap);
            assert_eq!(seq_out[0].emitter.as_ptr(), strip0_emitter_ptr);
            assert_eq!(seq_out[0].emitter.capacity(), strip0_emitter_cap);
            assert_eq!(seq_out[0].points.as_ptr(), strip0_points_ptr);
            assert_eq!(seq_out[0].points.capacity(), strip0_points_cap);
            let fresh = extract_trails(seq_engine.world()).unwrap();
            assert_strips_bit_exact(&fresh, &seq_out);
        }
    }
}
