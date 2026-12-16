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

/// A read-only projection. It neither samples mutable RNG nor advances animation.
/// Callers may sort the returned stable UUID/serial order for their render backend.
pub fn extract_particles(world: &EngineWorld) -> Result<Vec<ParticleRenderInstance>, String> {
    if !world.has_component_type::<ParticleEmitter>()
        || !world.has_component_type::<ParticleState>()
    {
        return Ok(Vec::new());
    }
    let mut emitters: Vec<(&str, &ParticleEmitter, &ParticleState, Option<Mat4>)> = Vec::new();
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
        emitters.push((id, source, state, local_frame));
    }
    if total == 0 {
        return Ok(Vec::new());
    }

    if total >= PARALLEL_EXTRACT_THRESHOLD && crate::parallel::worker_count() > 1 {
        let workers = crate::parallel::worker_count();
        let target_chunk = (total.div_ceil(workers * 2)).max(256);
        struct ExtractChunk<'a> {
            id: &'a str,
            source: &'a ParticleEmitter,
            local_frame: Option<Mat4>,
            particles: &'a [Particle],
            out: Vec<ParticleRenderInstance>,
        }
        let mut chunks = Vec::new();
        for &(id, source, state, local_frame) in &emitters {
            for slice in state.particles.chunks(target_chunk) {
                chunks.push(ExtractChunk {
                    id,
                    source,
                    local_frame,
                    particles: slice,
                    out: Vec::new(),
                });
            }
        }
        crate::parallel::try_for_each_chunk_mut(&mut chunks, 1, |_, batch| {
            for chunk in batch.iter_mut() {
                let mut out = Vec::with_capacity(chunk.particles.len());
                let mut cached_frame: Option<(&[[f32; 4]; 4], Mat4)> = None;
                for particle in chunk.particles {
                    let birth_mat = match cached_frame {
                        Some((prev, mat)) if prev == &particle.birth_frame => mat,
                        _ => {
                            let mat = Mat4::from_cols_array_2d(&particle.birth_frame);
                            cached_frame = Some((&particle.birth_frame, mat));
                            mat
                        }
                    };
                    out.push(render_particle_with_frame(
                        chunk.id,
                        chunk.source,
                        particle,
                        birth_mat,
                        chunk.local_frame,
                    )?);
                }
                chunk.out = out;
            }
            Ok::<(), String>(())
        })?;
        let mut output = Vec::with_capacity(total);
        for chunk in chunks {
            output.extend(chunk.out);
        }
        return Ok(output);
    }

    let mut output = Vec::with_capacity(total);
    for (id, source, state, local_frame) in emitters {
        let mut cached_frame: Option<(&[[f32; 4]; 4], Mat4)> = None;
        for particle in &state.particles {
            let birth_mat = match cached_frame {
                Some((prev, mat)) if prev == &particle.birth_frame => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(&particle.birth_frame);
                    cached_frame = Some((&particle.birth_frame, mat));
                    mat
                }
            };
            output.push(render_particle_with_frame(
                id,
                source,
                particle,
                birth_mat,
                local_frame,
            )?);
        }
    }
    Ok(output)
}
/// Shared by rendering and restore admission. Position checks must not allocate
/// render IDs/textures or sample unrelated color/atlas curves for every birth.
pub(super) fn particle_position(
    source: &ParticleEmitter,
    particle: &Particle,
    local_frame: Mat4,
) -> Result<Vec3, String> {
    let birth_mat = Mat4::from_cols_array_2d(&particle.birth_frame);
    let local = (source.space == ParticleSpace::Local).then_some(local_frame);
    particle_kinematics_with_frame(source, particle, birth_mat, local, false).map(|(pos, _)| pos)
}

/// Fused position + optional velocity evaluation reusing a caller-cached birth matrix
/// and skipping `Mat4::IDENTITY` multiplication in `ParticleSpace::World`.
pub(super) fn particle_kinematics_with_frame(
    source: &ParticleEmitter,
    particle: &Particle,
    birth_mat: Mat4,
    local_frame: Option<Mat4>,
    need_velocity: bool,
) -> Result<(Vec3, Option<[f32; 3]>), String> {
    if let Some(motion) = &particle.motion {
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
    let start = birth_mat.transform_point3(sampling::position(source, particle.serial));
    let initial_velocity = birth_mat.transform_vector3(sampling::velocity(source, particle.serial));
    let time = particle.age_ticks as f32 / 60.;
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

fn render_particle_with_frame(
    id: &str,
    source: &ParticleEmitter,
    particle: &Particle,
    birth_mat: Mat4,
    local_frame: Option<Mat4>,
) -> Result<ParticleRenderInstance, String> {
    let (position, velocity) = particle_kinematics_with_frame(
        source,
        particle,
        birth_mat,
        local_frame,
        source.billboard.is_some(),
    )?;
    let time = particle.age_ticks as f32 / 60.;
    let phase = particle.age_ticks as f32 / particle.lifetime_ticks as f32;
    let size = size_at(&source.size, phase);
    let color = color_at(&source.color, phase);
    let base_rot = if source.rotation[0] == source.rotation[1] {
        source.rotation[0]
    } else {
        runtime::sample_range(
            source,
            particle.serial,
            7,
            source.rotation[0],
            source.rotation[1],
        )
    };
    let ang_vel = if source.angular_velocity[0] == source.angular_velocity[1] {
        source.angular_velocity[0]
    } else {
        runtime::sample_range(
            source,
            particle.serial,
            8,
            source.angular_velocity[0],
            source.angular_velocity[1],
        )
    };
    let rotation = base_rot + ang_vel * time;
    let uv_rect = source.texture.as_ref().map_or([0., 0., 1., 1.], |texture| {
        let count = texture.columns * texture.rows;
        let clock = particle.age_ticks / texture.frame_ticks;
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
    Ok(ParticleRenderInstance {
        emitter: id.into(),
        serial: particle.serial,
        position: position.to_array(),
        size,
        rotation,
        billboard: source.billboard.clone(),
        velocity,
        color,
        uv_rect,
        texture: source.texture.as_ref().map(|t| t.asset.clone()),
        mesh: source.mesh.clone(),
        soft_distance: source.soft_distance,
        dimension: source.dimension,
        blend: source.blend,
        layer: source.layer,
    })
}
fn size_at(keys: &[ParticleSizeKey], phase: f32) -> f32 {
    let next = keys
        .iter()
        .position(|k| k.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    a.value + (b.value - a.value) * blend
}
fn color_at(keys: &[ParticleColorKey], phase: f32) -> [f32; 4] {
    let next = keys
        .iter()
        .position(|k| k.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    std::array::from_fn(|i| a.value[i] + (b.value[i] - a.value[i]) * blend)
}
