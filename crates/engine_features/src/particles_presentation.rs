use super::*;
use engine_core::EngineWorld;
use glam::{Mat4, Vec3};
use std::collections::BTreeSet;

pub fn particle_mesh_ids(world: &EngineWorld) -> Vec<String> {
    world
        .query::<ParticleEmitter>()
        .into_iter()
        .filter_map(|id| world.get::<ParticleEmitter>(&id)?.mesh.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
pub fn particle_texture_ids(world: &EngineWorld) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for id in world.query::<ParticleEmitter>() {
        let source = world.get::<ParticleEmitter>(&id).unwrap();
        if let Some(texture) = &source.texture {
            ids.insert(texture.asset.clone());
        }
        if let Some(texture) = source
            .trail
            .as_ref()
            .and_then(|trail| trail.texture.as_ref())
        {
            ids.insert(texture.clone());
        }
    }
    ids.into_iter().collect()
}
/// A read-only projection. It neither samples mutable RNG nor advances animation.
/// Callers may sort the returned stable UUID/serial order for their render backend.
pub fn extract_particles(world: &EngineWorld) -> Result<Vec<ParticleRenderInstance>, String> {
    let mut output = Vec::new();
    for id in world.query::<ParticleEmitter>() {
        let source = world.get::<ParticleEmitter>(&id).unwrap();
        let Some(state) = world.get::<ParticleState>(&id) else {
            continue;
        };
        let local_frame = if source.space == ParticleSpace::Local {
            world.world_matrix(&id)?
        } else {
            Mat4::IDENTITY
        };
        for particle in &state.particles {
            output.push(render_particle(&id, source, particle, local_frame)?);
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
    if let Some(motion) = &particle.motion {
        return Ok(Vec3::from_array(motion.position));
    }
    let frame = Mat4::from_cols_array_2d(&particle.birth_frame);
    let start = frame.transform_point3(sampling::position(source, particle.serial));
    let velocity = frame.transform_vector3(sampling::velocity(source, particle.serial));
    let time = particle.age_ticks as f32 / 60.;
    let position = local_frame.transform_point3(
        start + velocity * time + Vec3::from_array(source.acceleration) * (0.5 * time * time),
    );
    if !position.is_finite() || position.abs().max_element() > 10000000. {
        return Err("Particle position exceeds finite presentation bounds".into());
    }
    Ok(position)
}

/// Derivative of the same trajectory used for position, excluding motion of the
/// emitter frame itself. Collision particles use their completed solver velocity.
pub(super) fn particle_velocity(
    source: &ParticleEmitter,
    particle: &Particle,
    local_frame: Mat4,
) -> Result<[f32; 3], String> {
    let velocity = if let Some(motion) = &particle.motion {
        Vec3::from_array(motion.velocity)
    } else {
        let frame = Mat4::from_cols_array_2d(&particle.birth_frame);
        local_frame.transform_vector3(
            frame.transform_vector3(sampling::velocity(source, particle.serial))
                + Vec3::from_array(source.acceleration) * (particle.age_ticks as f32 / 60.),
        )
    };
    if !velocity.is_finite() || velocity.abs().max_element() > 10_000_000. {
        return Err("Particle velocity exceeds finite presentation bounds".into());
    }
    Ok(velocity.to_array())
}

pub(super) fn render_particle(
    id: &str,
    source: &ParticleEmitter,
    particle: &Particle,
    local_frame: Mat4,
) -> Result<ParticleRenderInstance, String> {
    let position = particle_position(source, particle, local_frame)?;
    let time = particle.age_ticks as f32 / 60.;
    let phase = particle.age_ticks as f32 / particle.lifetime_ticks as f32;
    let size = size_at(&source.size, phase);
    let color = color_at(&source.color, phase);
    let rotation = runtime::sample_range(
        source,
        particle.serial,
        7,
        source.rotation[0],
        source.rotation[1],
    ) + runtime::sample_range(
        source,
        particle.serial,
        8,
        source.angular_velocity[0],
        source.angular_velocity[1],
    ) * time;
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
        velocity: source
            .billboard
            .as_ref()
            .map(|_| particle_velocity(source, particle, local_frame))
            .transpose()?,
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
