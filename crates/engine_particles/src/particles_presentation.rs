use super::*;
use engine_core::EngineWorld;
use glam::{Mat4, Vec3};
use std::collections::BTreeSet;

pub fn particle_mesh_ids(world: &EngineWorld) -> Vec<String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Vec::new();
    }
    world
        .iter::<ParticleEmitter>()
        .filter_map(|(_, source)| source.mesh.as_deref())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}
pub fn particle_texture_ids(world: &EngineWorld) -> Vec<String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Vec::new();
    }
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for (_, source) in world.iter::<ParticleEmitter>() {
        if let Some(texture) = &source.texture {
            ids.insert(texture.asset.as_str());
        }
        if let Some(texture) = source
            .trail
            .as_ref()
            .and_then(|trail| trail.texture.as_deref())
        {
            ids.insert(texture);
        }
    }
    ids.into_iter().map(str::to_owned).collect()
}
const PARALLEL_EXTRACT_THRESHOLD: usize = 1_024;

/// Reusable scratch state for zero-allocation particle presentation extraction.
///
/// Retaining a `ParticleExtractionScratch` across frames reuses both the output
/// `Vec<ParticleRenderInstance>` (including inner `String` capacities) and internal
/// chunk-scheduling metadata across both sequential and parallel extraction paths.
#[derive(Default)]
pub struct ParticleExtractionScratch {
    output: Vec<ParticleRenderInstance>,
    chunk_ranges: Vec<(usize, usize, usize)>,
}

impl ParticleExtractionScratch {
    /// Extract all live particles into the scratch's retained output buffer and return
    /// a borrowed slice in deterministic ascending emitter UUID / particle serial order.
    pub fn extract(&mut self, world: &EngineWorld) -> Result<&[ParticleRenderInstance], String> {
        let mut output = std::mem::take(&mut self.output);
        let result = extract_particles_with_scratch(world, self, &mut output);
        self.output = output;
        result?;
        Ok(&self.output)
    }

    #[cfg(test)]
    pub(crate) fn output_buffer(&self) -> &[ParticleRenderInstance] {
        &self.output
    }

    #[cfg(test)]
    pub(crate) fn output_capacity(&self) -> usize {
        self.output.capacity()
    }
}

#[inline]
fn empty_render_instance() -> ParticleRenderInstance {
    ParticleRenderInstance {
        emitter: String::new(),
        serial: 0,
        position: [0.0; 3],
        size: 0.0,
        rotation: 0.0,
        billboard: None,
        velocity: None,
        color: [0.0; 4],
        uv_rect: [0.0, 0.0, 1.0, 1.0],
        texture: None,
        mesh: None,
        soft_distance: 0.0,
        dimension: ParticleDimension::Billboard,
        blend: ParticleBlend::Alpha,
        layer: 0,
    }
}

#[inline]
fn write_string_slot(slot: &mut String, value: &str) {
    if slot.as_str() != value {
        slot.clear();
        slot.push_str(value);
    }
}

#[inline]
fn write_opt_string_slot(slot: &mut Option<String>, value: Option<&str>) {
    match (slot, value) {
        (Some(existing), Some(src)) => {
            if existing.as_str() != src {
                existing.clear();
                existing.push_str(src);
            }
        }
        (slot @ None, Some(src)) => *slot = Some(src.to_owned()),
        (slot, None) => *slot = None,
    }
}

struct HoistedEmitterMeta<'a> {
    need_velocity: bool,
    const_rotation: Option<f32>,
    const_angular_velocity: Option<f32>,
    texture_asset: Option<&'a str>,
    mesh_asset: Option<&'a str>,
}

impl<'a> HoistedEmitterMeta<'a> {
    #[inline]
    fn from_source(source: &'a ParticleEmitter) -> Self {
        Self {
            need_velocity: source.billboard.is_some(),
            const_rotation: (source.rotation[0] == source.rotation[1])
                .then_some(source.rotation[0] + 0.0),
            const_angular_velocity: (source.angular_velocity[0] == source.angular_velocity[1])
                .then_some(source.angular_velocity[0] + 0.0),
            texture_asset: source.texture.as_ref().map(|t| t.asset.as_str()),
            mesh_asset: source.mesh.as_deref(),
        }
    }
}

struct EmitterExtractWork<'a> {
    id: &'a str,
    source: &'a ParticleEmitter,
    state: &'a ParticleState,
    local_frame: Option<Mat4>,
    meta: HoistedEmitterMeta<'a>,
}

fn fill_particle_slice(
    work: &EmitterExtractWork<'_>,
    start: usize,
    out_slice: &mut [ParticleRenderInstance],
) -> Result<(), String> {
    let pool = &work.state.particles;
    let mut cached_cohort: Option<(u32, Mat4)> = None;
    for (offset, slot) in out_slice.iter_mut().enumerate() {
        let idx = start + offset;
        let c_idx = pool.cohort_idx[idx];
        let birth_mat = match cached_cohort {
            Some((prev, mat)) if prev == c_idx => mat,
            _ => {
                let mat = Mat4::from_cols_array_2d(&pool.cohorts[c_idx as usize].birth_frame);
                cached_cohort = Some((c_idx, mat));
                mat
            }
        };
        write_particle_with_frame(
            slot,
            work.id,
            work.source,
            pool.serial[idx],
            pool.age_ticks[idx],
            pool.lifetime_ticks[idx],
            pool.motion(idx),
            birth_mat,
            work.local_frame,
            &work.meta,
        )?;
    }
    Ok(())
}

fn extract_particles_impl(
    world: &EngineWorld,
    chunk_ranges: &mut Vec<(usize, usize, usize)>,
    out: &mut Vec<ParticleRenderInstance>,
    allow_parallel: bool,
) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>()
        || !world.has_component_type::<ParticleState>()
    {
        out.clear();
        return Ok(());
    }
    let mut emitters: Vec<EmitterExtractWork<'_>> = Vec::new();
    let mut total = 0usize;
    for (id, source) in world.iter::<ParticleEmitter>() {
        let Some(state) = world.get::<ParticleState>(id) else {
            continue;
        };
        if state.particles.is_empty() {
            continue;
        }
        let local_frame = if source.space == ParticleSpace::Local {
            Some(world.world_matrix(id)?)
        } else {
            None
        };
        total += state.particles.len();
        emitters.push(EmitterExtractWork {
            id,
            source,
            state,
            local_frame,
            meta: HoistedEmitterMeta::from_source(source),
        });
    }
    if total == 0 {
        out.clear();
        return Ok(());
    }

    if out.len() < total {
        out.resize_with(total, empty_render_instance);
    } else {
        out.truncate(total);
    }

    let result = if allow_parallel
        && total >= PARALLEL_EXTRACT_THRESHOLD
        && crate::parallel::worker_count() > 1
    {
        let workers = crate::parallel::worker_count();
        let target_chunk = (total.div_ceil(workers * 2)).max(256);
        chunk_ranges.clear();
        for (emitter_idx, emitter) in emitters.iter().enumerate() {
            let count = emitter.state.particles.len();
            let mut offset = 0usize;
            while offset < count {
                let len = (count - offset).min(target_chunk);
                chunk_ranges.push((emitter_idx, offset, len));
                offset += len;
            }
        }
        let mut rest = out.as_mut_slice();
        let mut jobs: Vec<(usize, usize, &mut [ParticleRenderInstance])> =
            Vec::with_capacity(chunk_ranges.len());
        for &(emitter_idx, start, len) in chunk_ranges.iter() {
            let (slice, tail) = rest.split_at_mut(len);
            rest = tail;
            jobs.push((emitter_idx, start, slice));
        }
        crate::parallel::try_for_each_chunk_mut(&mut jobs, 1, |_, batch| {
            for (emitter_idx, start, dst_slice) in batch.iter_mut() {
                let work = &emitters[*emitter_idx];
                fill_particle_slice(work, *start, dst_slice)?;
            }
            Ok::<(), String>(())
        })
    } else {
        let mut cursor = 0usize;
        let mut outcome = Ok(());
        for work in &emitters {
            let len = work.state.particles.len();
            if let Err(err) = fill_particle_slice(work, 0, &mut out[cursor..cursor + len]) {
                outcome = Err(err);
                break;
            }
            cursor += len;
        }
        outcome
    };

    if let Err(err) = result {
        out.clear();
        return Err(err);
    }
    Ok(())
}

/// Read-only particle projection writing directly into a caller-owned `out` buffer
/// using reusable scratch scheduling state. Steady-state frames reuse `out` and its
/// inner `String` capacities in place without intermediate per-chunk `Vec` allocations.
pub fn extract_particles_with_scratch(
    world: &EngineWorld,
    scratch: &mut ParticleExtractionScratch,
    out: &mut Vec<ParticleRenderInstance>,
) -> Result<(), String> {
    extract_particles_impl(world, &mut scratch.chunk_ranges, out, true)
}

/// Read-only particle projection writing directly into a caller-owned `out` buffer,
/// reusing `out`'s existing allocation and inner `String` capacities in place across frames.
pub fn extract_particles_into(
    world: &EngineWorld,
    out: &mut Vec<ParticleRenderInstance>,
) -> Result<(), String> {
    let mut chunk_ranges = Vec::new();
    extract_particles_impl(world, &mut chunk_ranges, out, true)
}

/// A read-only projection. It neither samples mutable RNG nor advances animation.
/// Callers may sort the returned stable UUID/serial order for their render backend.
pub fn extract_particles(world: &EngineWorld) -> Result<Vec<ParticleRenderInstance>, String> {
    let mut out = Vec::new();
    extract_particles_into(world, &mut out)?;
    Ok(out)
}
/// Shared by rendering and restore admission. Position checks must not allocate
/// render IDs/textures or sample unrelated color/atlas curves for every birth.
pub(super) fn particle_position_at(
    source: &ParticleEmitter,
    pool: &ParticlePool,
    index: usize,
    local_frame: Mat4,
) -> Result<Vec3, String> {
    let birth_mat = Mat4::from_cols_array_2d(&pool.cohort_of(index).birth_frame);
    let local = (source.space == ParticleSpace::Local).then_some(local_frame);
    particle_kinematics_with_frame(
        source,
        pool.serial[index],
        pool.age_ticks[index],
        pool.motion(index),
        birth_mat,
        local,
        false,
    )
    .map(|(pos, _)| pos)
}

/// Fused position + optional velocity evaluation reusing a caller-cached birth matrix
/// and skipping `Mat4::IDENTITY` multiplication in `ParticleSpace::World`.
pub(super) fn particle_kinematics_with_frame(
    source: &ParticleEmitter,
    serial: u32,
    age_ticks: u32,
    motion: Option<&ParticleMotion>,
    birth_mat: Mat4,
    local_frame: Option<Mat4>,
    need_velocity: bool,
) -> Result<(Vec3, Option<[f32; 3]>), String> {
    if let Some(motion) = motion {
        let position = Vec3::from_array(motion.position);
        let velocity = if need_velocity {
            let v = Vec3::from_array(motion.velocity);
            if !v.is_finite() || v.abs().max_element() > 10_000_000. {
                return Err("Particle velocity exceeds finite presentation bounds".into());
            }
            Some(v.to_array())
        } else {
            None
        };
        return Ok((position, velocity));
    }
    let start = birth_mat.transform_point3(sampling::position(source, serial));
    let initial_velocity = birth_mat.transform_vector3(sampling::velocity(source, serial));
    let time = age_ticks as f32 / 60.;
    let accel = Vec3::from_array(source.acceleration);
    let local_pos = start + initial_velocity * time + accel * (0.5 * time * time);
    let position = match local_frame {
        Some(frame) => frame.transform_point3(local_pos),
        None => local_pos + Vec3::ZERO,
    };
    if !position.is_finite() || position.abs().max_element() > 10_000_000. {
        return Err("Particle position exceeds finite presentation bounds".into());
    }
    let velocity = if need_velocity {
        let local_vel = initial_velocity + accel * time;
        let v = match local_frame {
            Some(frame) => frame.transform_vector3(local_vel),
            None => local_vel + Vec3::ZERO,
        };
        if !v.is_finite() || v.abs().max_element() > 10_000_000. {
            return Err("Particle velocity exceeds finite presentation bounds".into());
        }
        Some(v.to_array())
    } else {
        None
    };
    Ok((position, velocity))
}

#[allow(clippy::too_many_arguments)]
fn write_particle_with_frame(
    slot: &mut ParticleRenderInstance,
    id: &str,
    source: &ParticleEmitter,
    serial: u32,
    age_ticks: u32,
    lifetime_ticks: u32,
    motion: Option<&ParticleMotion>,
    birth_mat: Mat4,
    local_frame: Option<Mat4>,
    meta: &HoistedEmitterMeta<'_>,
) -> Result<(), String> {
    let (position, velocity) = particle_kinematics_with_frame(
        source,
        serial,
        age_ticks,
        motion,
        birth_mat,
        local_frame,
        meta.need_velocity,
    )?;
    let time = age_ticks as f32 / 60.;
    let phase = age_ticks as f32 / lifetime_ticks as f32;
    let size = size_at(&source.size, phase);
    let color = color_at(&source.color, phase);
    let base_rot = match meta.const_rotation {
        Some(value) => value,
        None => runtime::sample_range(source, serial, 7, source.rotation[0], source.rotation[1]),
    };
    let ang_vel = match meta.const_angular_velocity {
        Some(value) => value,
        None => runtime::sample_range(
            source,
            serial,
            8,
            source.angular_velocity[0],
            source.angular_velocity[1],
        ),
    };
    let rotation = base_rot + ang_vel * time;
    let uv_rect = source.texture.as_ref().map_or([0., 0., 1., 1.], |texture| {
        let count = texture.columns * texture.rows;
        let clock = age_ticks / texture.frame_ticks;
        let frame = if texture.looped {
            clock % count
        } else {
            clock.min(count - 1)
        };
        let column = frame % texture.columns;
        let row = frame / texture.columns;
        [
            column as f32 / texture.columns as f32,
            row as f32 / texture.rows as f32,
            (column + 1) as f32 / texture.columns as f32,
            (row + 1) as f32 / texture.rows as f32,
        ]
    });
    write_string_slot(&mut slot.emitter, id);
    slot.serial = serial;
    slot.position = position.to_array();
    slot.size = size;
    slot.rotation = rotation;
    slot.billboard = source.billboard.clone();
    slot.velocity = velocity;
    slot.color = color;
    slot.uv_rect = uv_rect;
    write_opt_string_slot(&mut slot.texture, meta.texture_asset);
    write_opt_string_slot(&mut slot.mesh, meta.mesh_asset);
    slot.soft_distance = source.soft_distance;
    slot.dimension = source.dimension;
    slot.blend = source.blend;
    slot.layer = source.layer;
    Ok(())
}
#[inline]
pub(super) fn size_at_pub(keys: &[ParticleSizeKey], phase: f32) -> f32 {
    size_at(keys, phase)
}
#[inline]
pub(super) fn color_at_pub(keys: &[ParticleColorKey], phase: f32) -> [f32; 4] {
    color_at(keys, phase)
}
pub(super) fn append_emitter_legacy_instances(
    id: &str,
    source: &ParticleEmitter,
    state: &ParticleState,
    local_frame: Option<Mat4>,
    out: &mut Vec<ParticleRenderInstance>,
) -> Result<(), String> {
    let start = out.len();
    let count = state.particles.len();
    if count == 0 {
        return Ok(());
    }
    out.resize_with(start + count, empty_render_instance);
    let work = EmitterExtractWork {
        id,
        source,
        state,
        local_frame,
        meta: HoistedEmitterMeta::from_source(source),
    };
    if let Err(err) = fill_particle_slice(&work, 0, &mut out[start..start + count]) {
        out.truncate(start);
        return Err(err);
    }
    Ok(())
}
#[inline]
fn size_at(keys: &[ParticleSizeKey], phase: f32) -> f32 {
    if keys.len() == 2 && keys[0].time == 0. && keys[1].time == 1. {
        let blend = phase.clamp(0., 1.);
        return keys[0].value + (keys[1].value - keys[0].value) * blend;
    }
    let mut next = 1usize;
    let last = keys.len() - 1;
    while next < last && keys[next].time < phase {
        next += 1;
    }
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    a.value + (b.value - a.value) * blend
}
#[inline]
fn color_at(keys: &[ParticleColorKey], phase: f32) -> [f32; 4] {
    if keys.len() == 2 && keys[0].time == 0. && keys[1].time == 1. {
        let blend = phase.clamp(0., 1.);
        let a = keys[0].value;
        let b = keys[1].value;
        return [
            a[0] + (b[0] - a[0]) * blend,
            a[1] + (b[1] - a[1]) * blend,
            a[2] + (b[2] - a[2]) * blend,
            a[3] + (b[3] - a[3]) * blend,
        ];
    }
    let mut next = 1usize;
    let last = keys.len() - 1;
    while next < last && keys[next].time < phase {
        next += 1;
    }
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    std::array::from_fn(|i| a.value[i] + (b.value[i] - a.value[i]) * blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    fn build_multi_emitter_particle_engine() -> Engine {
        let mut entities = BTreeMap::new();

        let emitter_world_textured = ParticleEmitter {
            capacity: 900,
            seed: 11,
            autoplay: true,
            burst: 900,
            rate_per_second: 0,
            lifetime_ticks: [30, 60],
            space: ParticleSpace::World,
            rotation: [0.0, 0.0],
            angular_velocity: [-1.5, 2.5],
            acceleration: [0.25, -4.5, -0.1],
            billboard: Some(ParticleBillboard {
                aspect_ratio: 1.0,
                velocity_aligned: true,
                stretch_seconds: 0.1,
                max_length: 4.0,
            }),
            texture: Some(ParticleTexture {
                asset: "a".repeat(64),
                columns: 4,
                rows: 2,
                frame_ticks: 2,
                looped: true,
            }),
            ..Default::default()
        };
        let mut c1 = BTreeMap::new();
        c1.insert(
            engine_model::TRANSFORM.into(),
            serde_json::to_value(Transform::default()).unwrap(),
        );
        c1.insert(
            PARTICLE_EMITTER.into(),
            serde_json::to_value(&emitter_world_textured).unwrap(),
        );
        entities.insert(
            "00000000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "world_textured".into(),
                parent: None,
                components: c1,
            },
        );

        let emitter_local_mesh = ParticleEmitter {
            capacity: 200,
            seed: 29,
            autoplay: true,
            burst: 200,
            rate_per_second: 0,
            lifetime_ticks: [40, 80],
            space: ParticleSpace::Local,
            dimension: ParticleDimension::Xy,
            rotation: [-1.25, 1.25],
            angular_velocity: [0.5, 0.5],
            mesh: Some("b".repeat(64)),
            ..Default::default()
        };
        let mut c2 = BTreeMap::new();
        c2.insert(
            engine_model::TRANSFORM.into(),
            serde_json::to_value(&Transform {
                translation: [3.5, -1.25, 4.0],
                rotation: [0.0, 0.38268343, 0.0, 0.9238795],
                scale: [1.5, 1.0, 0.75],
            })
            .unwrap(),
        );
        c2.insert(
            PARTICLE_EMITTER.into(),
            serde_json::to_value(&emitter_local_mesh).unwrap(),
        );
        entities.insert(
            "00000000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "local_mesh".into(),
                parent: None,
                components: c2,
            },
        );

        let emitter_world_plain = ParticleEmitter {
            capacity: 700,
            seed: 97,
            autoplay: true,
            burst: 700,
            rate_per_second: 0,
            lifetime_ticks: [35, 70],
            space: ParticleSpace::World,
            acceleration: [0.0, -9.8, 0.0],
            ..Default::default()
        };
        let mut c3 = BTreeMap::new();
        c3.insert(
            engine_model::TRANSFORM.into(),
            serde_json::to_value(Transform::default()).unwrap(),
        );
        c3.insert(
            PARTICLE_EMITTER.into(),
            serde_json::to_value(&emitter_world_plain).unwrap(),
        );
        entities.insert(
            "00000000-0000-4000-8000-000000000003".into(),
            EntityDef {
                label: "world_plain".into(),
                parent: None,
                components: c3,
            },
        );

        let scene = Scene {
            schema_version: 1,
            id: "00000000-0000-4000-8000-000000000000".into(),
            label: "Particle Extract Test".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::ParticlesPlugin).unwrap();
        let mut engine = builder.build(scene, 0).unwrap();
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
        }
        engine
    }

    fn assert_instances_bit_exact(a: &[ParticleRenderInstance], b: &[ParticleRenderInstance]) {
        assert_eq!(a.len(), b.len());
        for (i, (lhs, rhs)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(lhs.emitter, rhs.emitter, "emitter mismatch at {i}");
            assert_eq!(lhs.serial, rhs.serial, "serial mismatch at {i}");
            assert_eq!(
                lhs.position.map(f32::to_bits),
                rhs.position.map(f32::to_bits),
                "position bits mismatch at {i}"
            );
            assert_eq!(
                lhs.size.to_bits(),
                rhs.size.to_bits(),
                "size bits mismatch at {i}"
            );
            assert_eq!(
                lhs.rotation.to_bits(),
                rhs.rotation.to_bits(),
                "rotation bits mismatch at {i}"
            );
            assert_eq!(lhs.billboard, rhs.billboard, "billboard mismatch at {i}");
            assert_eq!(
                lhs.velocity.map(|v| v.map(f32::to_bits)),
                rhs.velocity.map(|v| v.map(f32::to_bits)),
                "velocity bits mismatch at {i}"
            );
            assert_eq!(
                lhs.color.map(f32::to_bits),
                rhs.color.map(f32::to_bits),
                "color bits mismatch at {i}"
            );
            assert_eq!(
                lhs.uv_rect.map(f32::to_bits),
                rhs.uv_rect.map(f32::to_bits),
                "uv_rect bits mismatch at {i}"
            );
            assert_eq!(lhs.texture, rhs.texture, "texture mismatch at {i}");
            assert_eq!(lhs.mesh, rhs.mesh, "mesh mismatch at {i}");
            assert_eq!(
                lhs.soft_distance.to_bits(),
                rhs.soft_distance.to_bits(),
                "soft_distance bits mismatch at {i}"
            );
            assert_eq!(lhs.dimension, rhs.dimension, "dimension mismatch at {i}");
            assert_eq!(lhs.blend, rhs.blend, "blend mismatch at {i}");
            assert_eq!(lhs.layer, rhs.layer, "layer mismatch at {i}");
        }
    }

    #[test]
    fn parallel_particle_extraction_matches_sequential_bit_exact() {
        let engine = build_multi_emitter_particle_engine();
        let world = engine.world();

        let mut seq_ranges = Vec::new();
        let mut seq = Vec::new();
        extract_particles_impl(world, &mut seq_ranges, &mut seq, false).unwrap();
        assert_eq!(seq.len(), 1_800);

        let mut par_ranges = Vec::new();
        let mut par = Vec::new();
        extract_particles_impl(world, &mut par_ranges, &mut par, true).unwrap();
        assert_instances_bit_exact(&seq, &par);

        let direct = extract_particles(world).unwrap();
        assert_instances_bit_exact(&seq, &direct);

        let mut into_buf = Vec::new();
        extract_particles_into(world, &mut into_buf).unwrap();
        assert_instances_bit_exact(&seq, &into_buf);

        let mut scratch = ParticleExtractionScratch::default();
        let scratched = scratch.extract(world).unwrap();
        assert_instances_bit_exact(&seq, scratched);
    }

    #[test]
    fn particle_extraction_zero_realloc_steady_state() {
        let mut engine = build_multi_emitter_particle_engine();
        let mut scratch = ParticleExtractionScratch::default();
        let mut into_buf = Vec::new();

        // Warm frame
        let warm_scratch_len = scratch.extract(engine.world()).unwrap().len();
        extract_particles_into(engine.world(), &mut into_buf).unwrap();
        assert_eq!(warm_scratch_len, 1_800);
        assert_eq!(into_buf.len(), 1_800);

        let scratch_ptr = scratch.output_buffer().as_ptr();
        let scratch_cap = scratch.output_capacity();
        let ranges_ptr = scratch.chunk_ranges.as_ptr();
        let ranges_cap = scratch.chunk_ranges.capacity();
        let into_ptr = into_buf.as_ptr();
        let into_cap = into_buf.capacity();

        let slot0_emitter_ptr = into_buf[0].emitter.as_ptr();
        let slot0_emitter_cap = into_buf[0].emitter.capacity();
        let slot0_tex_ptr = into_buf[0].texture.as_ref().unwrap().as_ptr();
        let slot0_tex_cap = into_buf[0].texture.as_ref().unwrap().capacity();
        let slot900_mesh_ptr = into_buf[900].mesh.as_ref().unwrap().as_ptr();
        let slot900_mesh_cap = into_buf[900].mesh.as_ref().unwrap().capacity();

        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
            let world = engine.world();

            let extracted = scratch.extract(world).unwrap();
            assert_eq!(extracted.len(), 1_800);
            assert_eq!(scratch.output_buffer().as_ptr(), scratch_ptr);
            assert_eq!(scratch.output_capacity(), scratch_cap);
            assert_eq!(scratch.chunk_ranges.as_ptr(), ranges_ptr);
            assert_eq!(scratch.chunk_ranges.capacity(), ranges_cap);

            extract_particles_into(world, &mut into_buf).unwrap();
            assert_eq!(into_buf.len(), 1_800);
            assert_eq!(into_buf.as_ptr(), into_ptr);
            assert_eq!(into_buf.capacity(), into_cap);
            assert_eq!(into_buf[0].emitter.as_ptr(), slot0_emitter_ptr);
            assert_eq!(into_buf[0].emitter.capacity(), slot0_emitter_cap);
            assert_eq!(
                into_buf[0].texture.as_ref().unwrap().as_ptr(),
                slot0_tex_ptr
            );
            assert_eq!(
                into_buf[0].texture.as_ref().unwrap().capacity(),
                slot0_tex_cap
            );
            assert_eq!(
                into_buf[900].mesh.as_ref().unwrap().as_ptr(),
                slot900_mesh_ptr
            );
            assert_eq!(
                into_buf[900].mesh.as_ref().unwrap().capacity(),
                slot900_mesh_cap
            );

            let fresh = extract_particles(world).unwrap();
            assert_instances_bit_exact(&fresh, scratch.output_buffer());
            assert_instances_bit_exact(&fresh, &into_buf);
        }
    }
}
