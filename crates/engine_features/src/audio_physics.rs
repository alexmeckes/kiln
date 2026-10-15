//! Versioned read-only services supplied by the dimensional physics plugins.
use super::{AudioPhysicsDimension, AudioPhysicsHit, AudioPhysicsOcclusion};
use engine_core::EngineWorld;
use serde::{Deserialize, Serialize};

pub type AudioPhysicsSample =
    fn(&EngineWorld, &AudioPhysicsRay) -> Result<Option<AudioPhysicsHit>, String>;
pub struct AudioPhysics2dQuery {
    pub sample: AudioPhysicsSample,
    pub scope: &'static str,
}
pub struct AudioPhysics3dQuery {
    pub sample: AudioPhysicsSample,
    pub scope: &'static str,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioPhysicsRay {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub max_distance: f32,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}
pub(super) fn query(
    world: &EngineWorld,
    listener: &str,
    from: [f32; 3],
    to: [f32; 3],
    config: &AudioPhysicsOcclusion,
) -> Result<(Option<AudioPhysicsHit>, String), String> {
    let (sample, scope) = match config.dimension {
        AudioPhysicsDimension::Xy => {
            let q = world
                .extension::<AudioPhysics2dQuery>()
                .ok_or("Install Physics2dPlugin for XY audio occlusion")?;
            (q.sample, q.scope)
        }
        AudioPhysicsDimension::Xyz => {
            let q = world
                .extension::<AudioPhysics3dQuery>()
                .ok_or("Install PhysicsPlugin for XYZ audio occlusion")?;
            (q.sample, q.scope)
        }
    };
    let mut start = glam::Vec3::from_array(from);
    let mut end = glam::Vec3::from_array(to);
    if config.dimension == AudioPhysicsDimension::Xy {
        start.z = 0.;
        end.z = 0.;
    }
    let delta = end - start;
    let distance = delta.length();
    if !distance.is_finite()
        || distance > 100000.
        || start.abs().max_element() > 100000.
        || end.abs().max_element() > 100000.
    {
        return Err("Physics audio ray endpoints/distance exceed100000m".into());
    }
    if distance <= 0.0002 {
        return Ok((None, scope.into()));
    }
    let direction = delta / distance;
    // Open endpoints avoid grazing a source/listener surface. The listener owner
    // is excluded explicitly; use collision groups for the source's own body.
    let ray = AudioPhysicsRay {
        origin: (start + direction * 0.0001).to_array(),
        direction: direction.to_array(),
        max_distance: distance - 0.0002,
        memberships: config.memberships,
        filter: config.filter,
        excluded_entities: vec![listener.into()],
    };
    let hit = sample(world, &ray)?;
    if let Some(hit) = &hit
        && (!world.contains(&hit.entity)
            || !hit.distance.is_finite()
            || !(0. ..=ray.max_distance).contains(&hit.distance)
            || hit.point.iter().chain(&hit.normal).any(|v| !v.is_finite()))
    {
        return Err("Physics audio provider returned an invalid hit".into());
    }
    Ok((hit, scope.into()))
}
