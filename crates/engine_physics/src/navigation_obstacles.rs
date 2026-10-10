//! Explicit dynamic navigation obstacles. Whole-region closure is conservative;
//! neither moving colliders nor render meshes silently mutate a navigation mesh.
use super::*;
use glam::Vec3;
pub const NAVIGATION_OBSTACLE: &str = "engine.navigation_obstacle@1";
pub const MAX_NAVIGATION_OBSTACLES: usize = 128;
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacle {
    pub mesh: String,
    pub half_extents: [f32; 3],
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObstacleSample {
    pub entity: String,
    pub min: [f32; 3],
    pub max: [f32; 3],
}
fn validate(value: &NavigationObstacle) -> Result<(), String> {
    if !canonical_id(&value.mesh)
        || !value
            .half_extents
            .iter()
            .all(|v| v.is_finite() && (0.001..=1000.).contains(v))
    {
        return Err("Navigation obstacle requires mesh UUID and half-extents 0.001..1000".into());
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<NavigationObstacle>(
        NAVIGATION_OBSTACLE,
        json!({
            "requires": ["engine.transform3d@1"],
            "entity_references": ["/mesh"],
            "description": "Explicit transformed box that conservatively closes intersecting navigation regions. Radius/height expansion is applied per agent; no implicit collision-to-mesh edits.",
            "fields": {
                "mesh": {"type": "entity_id", "requires": [NAVIGATION_MESH]},
                "half_extents": "float3, 0.001..1000",
                "enabled": "boolean"
            }
        }),
        validate,
    )?;
    Ok(())
}
pub(super) fn sample(
    world: &EngineWorld,
    mesh: &str,
) -> Result<Vec<NavigationObstacleSample>, String> {
    let ids = world.query::<NavigationObstacle>();
    if ids.len() > MAX_NAVIGATION_OBSTACLES {
        return Err("Navigation supports at most 128 dynamic obstacles".into());
    }
    let mut samples = Vec::new();
    for id in ids {
        let obstacle = world.get::<NavigationObstacle>(&id).unwrap();
        validate(obstacle)?;
        if !obstacle.enabled || obstacle.mesh != mesh {
            continue;
        }
        let matrix = world.world_matrix(&id)?;
        let extents = Vec3::from_array(obstacle.half_extents);
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                for z in [-1., 1.] {
                    let point = matrix.transform_point3(extents * Vec3::new(x, y, z));
                    min = min.min(point);
                    max = max.max(point);
                }
            }
        }
        samples.push(NavigationObstacleSample {
            entity: id,
            min: min.to_array(),
            max: max.to_array(),
        });
    }
    Ok(samples)
}
pub(super) fn closures(
    bake: &NavigationBake,
    profile: NavigationQueryProfile,
    samples: &[NavigationObstacleSample],
) -> Result<BTreeSet<String>, String> {
    if samples.len() > MAX_NAVIGATION_OBSTACLES
        || !samples.windows(2).all(|p| p[0].entity < p[1].entity)
    {
        return Err("Navigation obstacle samples exceed capacity or UUID order".into());
    }
    for sample in samples {
        if !canonical_id(&sample.entity)
            || !(0..3).all(|i| {
                sample.min[i].is_finite()
                    && sample.max[i].is_finite()
                    && sample.min[i].abs() <= 100000.
                    && sample.max[i].abs() <= 100000.
                    && sample.min[i] < sample.max[i]
            })
        {
            return Err("Navigation obstacle sampled bounds invalid".into());
        }
    }
    let mut excluded = BTreeSet::new();
    for (id, region) in &bake.regions {
        let min = region
            .vertices
            .iter()
            .map(|v| Vec3::from_array(*v))
            .fold(Vec3::splat(f32::INFINITY), Vec3::min);
        let max = region
            .vertices
            .iter()
            .map(|v| Vec3::from_array(*v))
            .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
        if samples.iter().any(|s| {
            min.x - profile.radius < s.max[0]
                && max.x + profile.radius > s.min[0]
                && min.z - profile.radius < s.max[2]
                && max.z + profile.radius > s.min[2]
                && min.y + 0.0001 < s.max[1]
                && max.y + profile.height > s.min[1]
        }) {
            excluded.insert(id.clone());
        }
    }
    Ok(excluded)
}
