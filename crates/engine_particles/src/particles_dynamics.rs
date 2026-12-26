//! Physics adapters observe completed colliders; particle motion has no solver authority.
use super::*;
use engine_core::{EngineWorld, ReadWorld};
use glam::{Mat4, Vec3};

pub struct ParticleCollisionQuery {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub distance: f32,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entity: String,
}
pub struct ParticleCollisionHit {
    pub distance: f32,
    pub normal: [f32; 3],
}
pub type ParticleQueryFn =
    fn(&EngineWorld, &ParticleCollisionQuery) -> Result<Option<ParticleCollisionHit>, String>;
pub type ParticleQueryReadFn =
    fn(&ReadWorld<'_>, &ParticleCollisionQuery) -> Result<Option<ParticleCollisionHit>, String>;
#[derive(Clone, Copy)]
pub struct ParticleQuery2d {
    pub cast: ParticleQueryFn,
}
#[derive(Clone, Copy)]
pub struct ParticleQuery3d {
    pub cast: ParticleQueryFn,
}
#[derive(Clone, Copy)]
pub struct ParticleQueryRead2d {
    pub cast: ParticleQueryReadFn,
}
#[derive(Clone, Copy)]
pub struct ParticleQueryRead3d {
    pub cast: ParticleQueryReadFn,
}

pub(super) fn adapter(
    world: &EngineWorld,
    c: &ParticleCollision,
) -> Result<ParticleQueryFn, String> {
    match c.dimension {
        crate::PerceptionDimension::Xy => world.extension::<ParticleQuery2d>().map(|a| a.cast),
        crate::PerceptionDimension::Xyz => world.extension::<ParticleQuery3d>().map(|a| a.cast),
    }
    .ok_or_else(|| "Particle collision requires the matching physics plugin".into())
}
pub(super) fn adapter_read(
    world: &ReadWorld<'_>,
    c: &ParticleCollision,
) -> Result<ParticleQueryReadFn, String> {
    match c.dimension {
        crate::PerceptionDimension::Xy => world.extension::<ParticleQueryRead2d>().map(|a| a.cast),
        crate::PerceptionDimension::Xyz => world.extension::<ParticleQueryRead3d>().map(|a| a.cast),
    }
    .ok_or_else(|| "Particle collision requires the matching physics plugin".into())
}
pub(super) fn has_adapter_read(world: &ReadWorld<'_>, c: &ParticleCollision) -> Result<(), String> {
    let present = match c.dimension {
        crate::PerceptionDimension::Xy => {
            world.extension::<ParticleQueryRead2d>().is_some()
                || world.extension::<ParticleQuery2d>().is_some()
        }
        crate::PerceptionDimension::Xyz => {
            world.extension::<ParticleQueryRead3d>().is_some()
                || world.extension::<ParticleQuery3d>().is_some()
        }
    };
    if present {
        Ok(())
    } else {
        Err("Particle collision requires the matching physics plugin".into())
    }
}
pub(super) fn birth_motion(
    source: &ParticleEmitter,
    serial: u32,
    frame: [[f32; 4]; 4],
) -> Result<Option<ParticleMotion>, String> {
    if source.collision.is_none() {
        return Ok(None);
    }
    let frame = Mat4::from_cols_array_2d(&frame);
    let motion = ParticleMotion {
        position: frame
            .transform_point3(sampling::position(source, serial))
            .to_array(),
        velocity: frame
            .transform_vector3(sampling::velocity(source, serial))
            .to_array(),
        hits: 0,
    };
    validate_motion(&motion)?;
    Ok(Some(motion))
}
pub(super) fn validate_motion(m: &ParticleMotion) -> Result<(), String> {
    if m.position
        .iter()
        .any(|x| !x.is_finite() || x.abs() > 100000.)
        || m.velocity
            .iter()
            .any(|x| !x.is_finite() || x.abs() > 10000.)
        || m.hits > 16
    {
        return Err("Particle physical motion requires bounded position 100000, velocity 10000 and hits 0..16".into());
    }
    Ok(())
}
fn advance_with_cast(
    id: &str,
    source: &ParticleEmitter,
    age_ticks: &mut u32,
    lifetime_ticks: u32,
    motion: Option<&mut ParticleMotion>,
    cast: impl FnOnce(
        &ParticleCollision,
        &ParticleCollisionQuery,
    ) -> Result<Option<ParticleCollisionHit>, String>,
) -> Result<bool, String> {
    let Some(collision) = &source.collision else {
        return Ok(false);
    };
    let motion = motion.ok_or("Colliding particle has no physical motion")?;
    let start = Vec3::from_array(motion.position);
    let velocity = Vec3::from_array(motion.velocity);
    let acceleration = Vec3::from_array(source.acceleration);
    let dt = 1. / 60.;
    let displacement = velocity * dt + acceleration * (0.5 * dt * dt);
    let mut next_velocity = velocity + acceleration * dt;
    let mut next_position = start + displacement;
    // XY sweeps ignore Z for querying but keep the authored Z plane for presentation.
    let delta = if collision.dimension == crate::PerceptionDimension::Xy {
        Vec3::new(displacement.x, displacement.y, 0.)
    } else {
        displacement
    };
    let distance = delta.length();
    let mut collided = false;
    if distance > 0.000001 {
        let direction = delta / distance;
        if let Some(hit) = cast(
            collision,
            &ParticleCollisionQuery {
                origin: start.to_array(),
                direction: direction.to_array(),
                distance,
                memberships: collision.memberships,
                filter: collision.filter,
                excluded_entity: id.into(),
            },
        )? {
            if !hit.distance.is_finite()
                || !(0. ..=distance).contains(&hit.distance)
                || !Vec3::from_array(hit.normal).is_finite()
            {
                return Err("Particle physics adapter returned an invalid hit".into());
            }
            collided = true;
            motion.hits += 1;
            let normal = Vec3::from_array(hit.normal).normalize_or_zero();
            next_position = start + direction * hit.distance + normal * 0.0001;
            if collision.dimension == crate::PerceptionDimension::Xy {
                next_position.z = start.z + displacement.z;
            }
            if collision.response == ParticleCollisionResponse::Kill
                || motion.hits >= collision.max_hits
                || normal == Vec3::ZERO
            {
                *age_ticks = lifetime_ticks;
            } else {
                let into = next_velocity.dot(normal).min(0.);
                let tangent = next_velocity - normal * next_velocity.dot(normal);
                next_velocity =
                    tangent * (1. - collision.friction) - normal * into * collision.restitution;
            }
        }
    }
    motion.position = next_position.to_array();
    motion.velocity = next_velocity.to_array();
    validate_motion(motion)?;
    Ok(collided)
}
pub(super) fn advance(
    world: &EngineWorld,
    id: &str,
    source: &ParticleEmitter,
    age_ticks: &mut u32,
    lifetime_ticks: u32,
    motion: Option<&mut ParticleMotion>,
) -> Result<bool, String> {
    advance_with_cast(
        id,
        source,
        age_ticks,
        lifetime_ticks,
        motion,
        |collision, query| adapter(world, collision)?(world, query),
    )
}
pub(super) fn advance_read(
    world: &ReadWorld<'_>,
    id: &str,
    source: &ParticleEmitter,
    age_ticks: &mut u32,
    lifetime_ticks: u32,
    motion: Option<&mut ParticleMotion>,
) -> Result<bool, String> {
    advance_with_cast(
        id,
        source,
        age_ticks,
        lifetime_ticks,
        motion,
        |collision, query| {
            if let Ok(cast) = adapter_read(world, collision) {
                return cast(world, query);
            }
            let (physics_state, cast) = match collision.dimension {
                crate::PerceptionDimension::Xy => (
                    "engine.physics2d.state@1",
                    world.extension::<ParticleQuery2d>().map(|a| a.cast),
                ),
                crate::PerceptionDimension::Xyz => (
                    "engine.physics.state@1",
                    world.extension::<ParticleQuery3d>().map(|a| a.cast),
                ),
            };
            let cast = cast.ok_or_else(|| {
                "Particle collision requires the matching physics plugin".to_owned()
            })?;
            world.query_with_optional_read(physics_state, PARTICLE_EMITTER, |w| cast(w, query))
        },
    )
}
